// Orbit iOS helper. MIT License, see the repository's LICENSE.
//
// A UI-test "test" that never ends: it serves HTTP on $ORBIT_HOST:$ORBIT_PORT and drives the
// screen with XCUITest. On a simulator the host is 127.0.0.1 (simulators share the Mac's
// network); on a real device it is the device's CoreDevice tunnel address, reachable only from
// the Mac it is plugged into. Orbit starts it with `xcodebuild test-without-building` and stops
// it with GET /quit or by killing xcodebuild.
//
// Requests (one per connection, answered with `Connection: close`):
//   GET /ping                         -> "orbit-ios 1"
//   GET /tree?app=<bundle id>         -> uiautomator-style XML of the app (points, not pixels),
//                                        plus a SpringBoard alert on top of it, if any
//   GET /foreground?candidates=a,b    -> the candidate running in the foreground, else springboard
//   GET /tap?x=&y=                    tap at a screen point
//   GET /press?x=&y=&ms=              long press
//   GET /swipe?x1=&y1=&x2=&y2=&ms=    press, drag, release
//   GET /type?app=&text=<base64>      type into the focused field
//   GET /key?app=&name=home|back|enter|delete&count=   (back taps the navigation bar's back button)
//   GET /keyboard?app=                -> "true"/"false"
//   GET /hidekeyboard?app=            close the keyboard: its Hide/Done key, else a tap on an
//                                     empty spot above it (never on a control)
//   GET /rotate                       turn the screen: upright to its side, and back
//   GET /screenshot                   -> base64 PNG of the screen (real devices; simctl on simulators)
//   GET /frame?w=<max px>&q=<0-100>   -> base64 JPEG of the screen, scaled down (live preview)
//   GET /film/start                   film the screen: pictures joined into an MP4
//   GET /film/stop                    -> size of the finished video in bytes
//   GET /film/part?from=&count=       -> base64 of a piece of it
//   GET /film/drop                    forget it
//   GET /launch?app=&args=<base64 of NUL-separated arguments>   (re)start an app and wait for it
//   GET /terminate?app=               stop an app if it runs
//   GET /quit
// Errors answer 500 with a one-line message.

import AVFoundation
import Foundation
import ImageIO
import Network
import CoreLocation
import XCTest

final class OrbitRunner: XCTestCase {
    func testServe() throws {
        let env = ProcessInfo.processInfo.environment
        guard let portText = env["ORBIT_PORT"], let port = NWEndpoint.Port(portText) else {
            XCTFail("ORBIT_PORT is not set")
            return
        }
        // If Orbit is killed outright it cannot say /quit: end after this long without requests.
        let idle = TimeInterval(env["ORBIT_IDLE_SECS"] ?? "") ?? 300
        let host = env["ORBIT_HOST"].flatMap { $0.isEmpty ? nil : $0 } ?? "127.0.0.1"
        if env["ORBIT_IOS_WAIT_IDLE"] != "1" {
            OrbitRunner.skipIdleWait()
        }
        OrbitRunner.leaveAlertsAlone()
        let server = try Server(host: host, port: port)
        server.start()
        print("ORBIT_IOS_READY \(portText)")
        // XCUITest calls must run on the main thread: the server hands requests to it.
        while !server.done {
            if !server.drain() && Date().timeIntervalSince(server.lastRequest) > idle {
                print("ORBIT_IOS_IDLE: no request for \(Int(idle)) s, stopping")
                break
            }
            RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        }
    }

    /// Before each read of the screen and each touch, XCTest waits until the app is idle: no
    /// animation and a quiet main loop. An app that keeps drawing (Flutter, a spinner, a moving
    /// banner) is never idle, so every call waits for XCTest's timeout, about 3 s. Orbit checks
    /// itself that the screen has settled, so the wait is switched off here (as WebDriverAgent
    /// does). `ORBIT_IOS_WAIT_IDLE=1` keeps it. Private methods: if a later Xcode renames them,
    /// nothing is changed and only the speed is lost.
    static func skipIdleWait() {
        guard let process = NSClassFromString("XCUIApplicationProcess") else { return }
        var skipped: [String] = []
        let two: @convention(block) (AnyObject, Bool, Bool) -> Void = { _, _, _ in }
        let three: @convention(block) (AnyObject, Bool, AnyObject?, Bool) -> Void = { _, _, _, _ in }
        let blocks: [(String, Any)] = [
            ("waitForQuiescenceIncludingAnimationsIdle:isPreEvent:", two),
            ("waitForQuiescenceIncludingAnimationsIdle:usingActivity:isPreEvent:", three),
        ]
        for (name, block) in blocks {
            guard let m = class_getInstanceMethod(process, NSSelectorFromString(name)) else { continue }
            method_setImplementation(m, imp_implementationWithBlock(block))
            skipped.append(name)
        }
        print("ORBIT_IOS_IDLE_WAIT_OFF: \(skipped.joined(separator: ", "))")
    }

    /// Before a touch, XCTest looks for an alert of another process ("Save Password?"), closes it
    /// by itself, and only then touches. Orbit's touch on "Not Now" then went to the page below the
    /// alert and opened what was there. Alerts are the test's to answer, so that is switched off
    /// here (as WebDriverAgent does). A private method: if a later Xcode renames it, nothing is
    /// changed.
    static func leaveAlertsAlone() {
        let name = "doesNotHandleUIInterruptions"
        guard let m = class_getInstanceMethod(XCUIApplication.self, NSSelectorFromString(name)) else { return }
        let yes: @convention(block) (AnyObject) -> Bool = { _ in true }
        method_setImplementation(m, imp_implementationWithBlock(yes))
        print("ORBIT_IOS_ALERTS_LEFT_ALONE: \(name)")
    }
}

final class Server {
    /// Processes that show system alerts over an app: permission prompts, then "Save Password?".
    /// The driver keeps the same list (`ALERT_HOSTS`).
    static let alertHosts = ["com.apple.springboard", "com.apple.SafariViewService"]

    private let listener: NWListener
    private let queue = DispatchQueue(label: "orbit-http")
    private var pending: [(String, [String: String], (Int, String) -> Void)] = []
    private let lock = NSLock()
    /// Live pictures have a queue of their own: they neither wait for a step nor hold one up.
    private let pictures = DispatchQueue(label: "orbit-pictures", qos: .userInitiated)
    private var asked = Date()
    var done = false
    private var film: Film?

    init(host: String, port: NWEndpoint.Port) throws {
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = NWEndpoint.hostPort(host: NWEndpoint.Host(host), port: port)
        params.allowLocalEndpointReuse = true
        listener = try NWListener(using: params)
    }

    func start() {
        listener.newConnectionHandler = { [weak self] c in self?.accept(c) }
        listener.start(queue: queue)
    }

    private func accept(_ c: NWConnection) {
        c.start(queue: queue)
        read(c, buffer: Data())
    }

    private func read(_ c: NWConnection, buffer: Data) {
        c.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, eof, err in
            guard let self else { return }
            var buf = buffer
            if let data { buf.append(data) }
            if let end = buf.range(of: Data("\r\n\r\n".utf8)) {
                let head = String(decoding: buf[..<end.lowerBound], as: UTF8.self)
                let (path, query) = Server.parse(head)
                self.enqueue(path, query) { code, body in
                    let bytes = Data(body.utf8)
                    let reason = code == 200 ? "OK" : "Error"
                    var out = Data("HTTP/1.1 \(code) \(reason)\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: \(bytes.count)\r\nConnection: close\r\n\r\n".utf8)
                    out.append(bytes)
                    c.send(content: out, completion: .contentProcessed { _ in c.cancel() })
                }
            } else if eof || err != nil {
                c.cancel()
            } else {
                self.read(c, buffer: buf)
            }
        }
    }

    static func parse(_ head: String) -> (String, [String: String]) {
        let first = head.split(separator: "\r\n").first.map(String.init) ?? ""
        let target = first.split(separator: " ").dropFirst().first.map(String.init) ?? "/"
        let comps = URLComponents(string: target)
        var q: [String: String] = [:]
        for item in comps?.queryItems ?? [] { q[item.name] = item.value ?? "" }
        return (comps?.path ?? target, q)
    }

    private func enqueue(_ path: String, _ q: [String: String], _ reply: @escaping (Int, String) -> Void) {
        lock.lock()
        asked = Date()
        lock.unlock()
        guard path == "/frame" else { return later(path, q, reply) }
        pictures.async { [self] in
            let width = Double(q["w"] ?? "") ?? 0
            let quality = (Double(q["q"] ?? "") ?? 70) / 100
            let jpeg = autoreleasepool { ScreenGrab.jpeg(maxWidth: width, quality: quality)?.base64EncodedString() }
            // This Xcode or iOS does not give pictures that way: XCTest's own, on the main thread.
            if let jpeg { reply(200, jpeg) } else { later(path, q, reply) }
        }
    }

    private func later(_ path: String, _ q: [String: String], _ reply: @escaping (Int, String) -> Void) {
        lock.lock()
        pending.append((path, q, reply))
        lock.unlock()
    }

    /// When the last request came in.
    var lastRequest: Date {
        lock.lock()
        defer { lock.unlock() }
        return asked
    }

    /// Run queued requests on the main thread. Returns whether there were any.
    @discardableResult
    func drain() -> Bool {
        lock.lock()
        let work = pending
        pending.removeAll()
        lock.unlock()
        for (path, q, reply) in work {
            do {
                reply(200, try handle(path, q))
            } catch {
                reply(500, "\(error)".replacingOccurrences(of: "\n", with: " "))
            }
        }
        if !work.isEmpty {
            // A long step is not idle time.
            lock.lock()
            asked = Date()
            lock.unlock()
        }
        return !work.isEmpty
    }

    struct Failure: Error, CustomStringConvertible {
        let description: String
    }

    private func num(_ q: [String: String], _ k: String) throws -> Double {
        guard let v = q[k], let d = Double(v) else { throw Failure(description: "missing number \(k)") }
        return d
    }

    private func app(_ q: [String: String]) -> XCUIApplication {
        let id = q["app"].flatMap { $0.isEmpty ? nil : $0 } ?? "com.apple.springboard"
        return XCUIApplication(bundleIdentifier: id)
    }

    /// A screen point, as a coordinate any app can tap (springboard covers the whole screen).
    private func point(_ x: Double, _ y: Double) -> XCUICoordinate {
        XCUIApplication(bundleIdentifier: "com.apple.springboard")
            .coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0))
            .withOffset(CGVector(dx: x, dy: y))
    }

    private func handle(_ path: String, _ q: [String: String]) throws -> String {
        switch path {
        case "/ping":
            return "orbit-ios 1"
        case "/tree":
            let a = app(q)
            let snap = try a.snapshot()
            var out = "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\">"
            Server.node(&out, snap, index: 0, bundle: q["app"] ?? "com.apple.springboard", depth: 0)
            // System alerts belong to other processes, not the app: add the one on top so flows
            // can tap "Allow" or "Not Now" and Orbit can report it.
            if (q["app"] ?? "com.apple.springboard") != "com.apple.springboard" {
                for host in Server.alertHosts where host != q["app"] {
                    let owner = XCUIApplication(bundleIdentifier: host)
                    // Asking an app that is not in front for its alerts is slow.
                    guard host == "com.apple.springboard" || owner.state == .runningForeground else { continue }
                    // One snapshot, searched here. `owner.alerts.firstMatch.exists` asks every
                    // element for its type, and on an iPad SpringBoard holds elements of the
                    // pointer service that never answer: about 2.7 s per read.
                    if let hostSnap = try? owner.snapshot(), let alertSnap = Server.firstAlert(hostSnap) {
                        Server.node(&out, alertSnap, index: 1, bundle: host, depth: 0)
                        break
                    }
                }
            }
            out += "</hierarchy>"
            return out
        case "/foreground":
            for id in (q["candidates"] ?? "").split(separator: ",") where !id.isEmpty {
                if XCUIApplication(bundleIdentifier: String(id)).state == .runningForeground {
                    return String(id)
                }
            }
            return "com.apple.springboard"
        case "/tap":
            point(try num(q, "x"), try num(q, "y")).tap()
            return ""
        case "/press":
            point(try num(q, "x"), try num(q, "y")).press(forDuration: try num(q, "ms") / 1000)
            return ""
        case "/swipe":
            let from = point(try num(q, "x1"), try num(q, "y1"))
            let to = point(try num(q, "x2"), try num(q, "y2"))
            // A short hold before the drag, then a velocity that matches the requested duration.
            let secs = max(try num(q, "ms") / 1000, 0.05)
            let dist = hypot(try num(q, "x2") - num(q, "x1"), try num(q, "y2") - num(q, "y1"))
            from.press(forDuration: 0.05, thenDragTo: to, withVelocity: XCUIGestureVelocity(dist / secs), thenHoldForDuration: 0)
            return ""
        case "/type":
            guard let b64 = q["text"], let data = Data(base64Encoded: b64), let text = String(data: data, encoding: .utf8) else {
                throw Failure(description: "text is not base64 UTF-8")
            }
            app(q).typeText(text)
            return ""
        case "/key":
            let count = Int(q["count"] ?? "1") ?? 1
            switch q["name"] ?? "" {
            case "home":
                XCUIDevice.shared.press(.home)
            case "back":
                // iOS has no back key: use the navigation bar's back button, like a person would.
                // Right after a tap the new screen may still be sliding in: wait for its bar.
                let a = app(q)
                let bar = a.navigationBars.firstMatch.buttons.firstMatch
                // Apps that draw their own bar (Flutter, React Native): a button near the top
                // whose id or label says back.
                let says = NSPredicate(format: "identifier CONTAINS[c] 'back' OR label CONTAINS[c] 'back'")
                let top = a.frame.height * 0.25
                let own = { a.buttons.matching(says).allElementsBoundByIndex.first(where: { $0.isHittable && $0.frame.minY < top }) }
                // Look now, then once more after the new screen has had time to slide in.
                for wait in [0.0, 1.5] {
                    if bar.waitForExistence(timeout: wait) {
                        bar.tap()
                        return ""
                    }
                    if let button = own() {
                        button.tap()
                        return ""
                    }
                }
                // Otherwise the swipe from the left edge that goes back in most iOS apps.
                let from = a.coordinate(withNormalizedOffset: CGVector(dx: 0.005, dy: 0.5))
                let to = a.coordinate(withNormalizedOffset: CGVector(dx: 0.75, dy: 0.5))
                from.press(forDuration: 0.05, thenDragTo: to, withVelocity: .fast, thenHoldForDuration: 0)
            case "enter":
                app(q).typeText("\n")
            case "delete":
                app(q).typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: count))
            default:
                throw Failure(description: "key \(q["name"] ?? "") has no iOS equivalent")
            }
            return ""
        case "/keyboard":
            return app(q).keyboards.count > 0 ? "true" : "false"
        case "/hidekeyboard":
            let a = app(q)
            let kb = a.keyboards.firstMatch
            if !kb.exists {
                return "ok"
            }
            let gone = { () -> Bool in
                let deadline = Date().addingTimeInterval(1.0)
                while Date() < deadline {
                    if !kb.exists { return true }
                    Thread.sleep(forTimeInterval: 0.1)
                }
                return false
            }
            for b in [kb.buttons["Hide keyboard"], kb.buttons["Dismiss keyboard"], a.toolbars.buttons["Done"]] where b.exists && b.isHittable {
                b.tap()
                if gone() { return "ok" }
            }
            // Many apps close the keyboard when the user taps outside the field. Tap a spot just
            // above the keyboard that is not inside any control.
            let snap = try a.snapshot()
            var controls: [CGRect] = []
            Server.collectControls(snap, into: &controls)
            let top = kb.frame.minY
            let width = a.frame.width
            var tries = 0
            for y in stride(from: top - 16, to: CGFloat(80), by: -28) where tries < 3 {
                for x in [width / 2, width * 0.12, width * 0.88] {
                    let p = CGPoint(x: x, y: y)
                    if controls.contains(where: { $0.contains(p) }) { continue }
                    point(Double(x), Double(y)).tap()
                    tries += 1
                    if gone() { return "ok" }
                    break
                }
            }
            throw Failure(description: "the keyboard could not be hidden: it has no Hide or Done key and tapping outside the field did not close it; close it in the flow (e.g. `key: enter`)")
        case "/rotate":
            let now = XCUIDevice.shared.orientation
            // Lying flat says nothing about the screen: then the picture tells.
            let picture = XCUIScreen.main.screenshot().image.size
            let onSide = now.isLandscape || (!now.isPortrait && picture.width > picture.height)
            XCUIDevice.shared.orientation = onSide ? .portrait : .landscapeLeft
            return ""
        case "/open":
            guard let raw = q["url"], let url = URL(string: raw), url.scheme != nil else {
                throw Failure(description: "open_link needs a full link with its scheme, like https://example.com or myapp://home")
            }
            XCUIDevice.shared.system.open(url)
            return ""
        case "/location":
            if let lat = Double(q["lat"] ?? ""), let lon = Double(q["lon"] ?? "") {
                XCUIDevice.shared.location = XCUILocation(location: CLLocation(latitude: lat, longitude: lon))
            } else {
                XCUIDevice.shared.location = nil
            }
            return ""
        case "/appearance":
            XCUIDevice.shared.appearance = q["dark"] == "1" ? .dark : .light
            return ""
        case "/screenshot":
            return XCUIScreen.main.screenshot().pngRepresentation.base64EncodedString()
        case "/frame":
            let image = XCUIScreen.main.screenshot().image
            let maxW = CGFloat(Double(q["w"] ?? "") ?? 0)
            let quality = CGFloat((Double(q["q"] ?? "") ?? 70) / 100)
            let px = image.size.width * image.scale
            var out = image
            if maxW > 0 && px > maxW {
                let ratio = maxW / px
                let format = UIGraphicsImageRendererFormat()
                format.scale = 1
                let size = CGSize(width: maxW, height: (image.size.height * image.scale * ratio).rounded())
                out = UIGraphicsImageRenderer(size: size, format: format).image { _ in
                    image.draw(in: CGRect(origin: .zero, size: size))
                }
            }
            guard let jpeg = out.jpegData(compressionQuality: quality) else {
                throw Failure(description: "the screen could not be encoded")
            }
            return jpeg.base64EncodedString()
        case "/film/start":
            guard film == nil else { throw Failure(description: "the screen is being filmed already; stop that first") }
            film = try Film()
            return ""
        case "/film/stop":
            guard let film else { throw Failure(description: "nothing is being filmed") }
            return String(try film.finish())
        case "/film/part":
            guard let film else { throw Failure(description: "there is no video") }
            let file = try FileHandle(forReadingFrom: film.url)
            defer { try? file.close() }
            try file.seek(toOffset: UInt64(try num(q, "from")))
            return (try file.read(upToCount: Int(try num(q, "count"))) ?? Data()).base64EncodedString()
        case "/film/drop":
            film?.drop()
            film = nil
            return ""
        case "/launch":
            let a = app(q)
            var args: [String] = []
            if let b64 = q["args"], !b64.isEmpty {
                guard let data = Data(base64Encoded: b64), let text = String(data: data, encoding: .utf8) else {
                    throw Failure(description: "args is not base64 UTF-8")
                }
                args = text.split(separator: "\0", omittingEmptySubsequences: false).map(String.init)
            }
            a.launchArguments = args
            // launch() stops a running copy first and waits until the app is idle.
            a.launch()
            return ""
        case "/terminate":
            let a = app(q)
            if a.state != .notRunning {
                a.terminate()
            }
            return ""
        case "/quit":
            done = true
            return ""
        default:
            throw Failure(description: "unknown request \(path)")
        }
    }

    static func typeName(_ t: XCUIElement.ElementType) -> String {
        switch t {
        case .application: return "Application"
        case .window: return "Window"
        case .other: return "Other"
        case .button: return "Button"
        case .staticText: return "StaticText"
        case .textField: return "TextField"
        case .secureTextField: return "SecureTextField"
        case .searchField: return "SearchField"
        case .textView: return "TextView"
        case .image: return "Image"
        case .cell: return "Cell"
        case .table: return "Table"
        case .collectionView: return "CollectionView"
        case .scrollView: return "ScrollView"
        case .navigationBar: return "NavigationBar"
        case .tabBar: return "TabBar"
        case .toolbar: return "Toolbar"
        case .switch: return "Switch"
        case .toggle: return "Toggle"
        case .slider: return "Slider"
        case .link: return "Link"
        case .alert: return "Alert"
        case .sheet: return "Sheet"
        case .keyboard: return "Keyboard"
        case .key: return "Key"
        case .webView: return "WebView"
        case .icon: return "Icon"
        case .segmentedControl: return "SegmentedControl"
        case .picker: return "Picker"
        case .pickerWheel: return "PickerWheel"
        case .activityIndicator: return "ActivityIndicator"
        case .progressIndicator: return "ProgressIndicator"
        default: return "Element\(t.rawValue)"
        }
    }

    static func esc(_ s: String) -> String {
        var o = ""
        for ch in s.unicodeScalars {
            switch ch {
            case "&": o += "&amp;"
            case "<": o += "&lt;"
            case ">": o += "&gt;"
            case "\"": o += "&quot;"
            case "\n": o += "&#10;"
            case "\r": o += "&#13;"
            case "\t": o += "&#9;"
            default:
                if ch.value >= 0x20 { o.unicodeScalars.append(ch) }
            }
        }
        return o
    }

    /// Frames of everything a tap could trigger, so a "tap outside" never hits one.
    static func collectControls(_ s: XCUIElementSnapshot, into out: inout [CGRect]) {
        let interactive: [XCUIElement.ElementType] = [
            .button, .cell, .link, .switch, .toggle, .textField, .secureTextField, .searchField, .textView,
            .slider, .stepper, .picker, .segmentedControl, .tab, .menuItem, .keyboard, .key,
        ]
        if interactive.contains(s.elementType) {
            out.append(s.frame)
        }
        for c in s.children {
            collectControls(c, into: &out)
        }
    }

    /// `hasFocus` is the focus engine's; the field that receives typing has `hasKeyboardFocus`,
    /// which XCTest keeps private. Without it a field looks unfocused whenever no on-screen
    /// keyboard is shown (a simulator using the Mac's keyboard, an iPad with a hardware one).
    static func isFocused(_ s: XCUIElementSnapshot) -> Bool {
        if s.hasFocus { return true }
        let key = "hasKeyboardFocus"
        guard let o = s as? NSObject, o.responds(to: NSSelectorFromString(key)) else { return false }
        return (o.value(forKey: key) as? Bool) ?? false
    }

    /// The first alert in a snapshot, near the top first (alerts sit a few levels down).
    static func firstAlert(_ root: XCUIElementSnapshot) -> XCUIElementSnapshot? {
        var level = [root]
        for _ in 0..<8 where !level.isEmpty {
            if let hit = level.first(where: { $0.elementType == .alert }) {
                return hit
            }
            level = level.flatMap { $0.children }
        }
        return nil
    }

    static func node(_ out: inout String, _ s: XCUIElementSnapshot, index: Int, bundle: String, depth: Int) {
        let type = typeName(s.elementType)
        let value = (s.value as? String) ?? ""
        let isText = [.textField, .secureTextField, .searchField, .textView].contains(s.elementType)
        // Visible text: a field's typed value (its label, often the placeholder, goes to desc),
        // otherwise the label.
        let text = isText ? value : s.label
        let desc = isText ? s.label : ""
        let f = s.frame
        let clickable = [.button, .cell, .link, .switch, .toggle, .textField, .secureTextField, .searchField, .icon, .key].contains(s.elementType)
        let scrollable = [.scrollView, .table, .collectionView, .webView].contains(s.elementType)
        let checked = (s.elementType == .switch || s.elementType == .toggle) && value == "1"
        out += "<node index=\"\(index)\" text=\"\(esc(text))\" resource-id=\"\(esc(s.identifier))\" class=\"\(type)\" package=\"\(esc(bundle))\" content-desc=\"\(esc(desc))\""
        out += " checkable=\"\(s.elementType == .switch || s.elementType == .toggle)\" checked=\"\(checked)\" clickable=\"\(clickable)\" enabled=\"\(s.isEnabled)\""
        out += " focusable=\"\(isText)\" focused=\"\(isFocused(s))\" scrollable=\"\(scrollable)\" long-clickable=\"false\" password=\"\(s.elementType == .secureTextField)\" selected=\"\(s.isSelected)\""
        if let hint = s.placeholderValue, !hint.isEmpty {
            out += " hint=\"\(esc(hint))\""
        }
        out += " bounds=\"[\(Int(f.minX.rounded())),\(Int(f.minY.rounded()))][\(Int(f.maxX.rounded())),\(Int(f.maxY.rounded()))]\""
        if s.children.isEmpty || depth > 80 {
            out += "/>"
            return
        }
        out += ">"
        for (i, c) in s.children.enumerated() {
            node(&out, c, index: i, bundle: bundle, depth: depth + 1)
        }
        out += "</node>"
    }
}

/// The screen as a JPEG straight from the device's test service, as WebDriverAgent asks for it.
/// `XCUIScreen.screenshot()` takes a lossless picture that then has to be read and packed again,
/// and only on the main thread. Private methods: if a later Xcode or iOS renames them, this
/// answers nil and the caller takes XCTest's own screenshot.
enum ScreenGrab {
    private static let lock = NSLock()
    private static var retryAt = Date.distantPast
    private static let send = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "objc_msgSend")

    /// The newest picture, at most `maxWidth` pixels wide (0: as the screen is).
    static func jpeg(maxWidth: Double, quality: Double) -> Data? {
        guard let full = full(quality: maxWidth > 0 ? 0.8 : quality) else { return nil }
        guard maxWidth > 0 else { return full }
        guard let source = CGImageSourceCreateWithData(full as CFData, nil),
            let p = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
            let w = (p[kCGImagePropertyPixelWidth] as? NSNumber)?.doubleValue,
            let h = (p[kCGImagePropertyPixelHeight] as? NSNumber)?.doubleValue
        else { return nil }
        let turned = ((p[kCGImagePropertyOrientation] as? NSNumber)?.intValue ?? 1) >= 5
        let (width, height) = turned ? (h, w) : (w, h)
        // Smaller pictures are read from the JPEG at a fraction of its size, which is quick.
        let side = max(width, height) * min(1, maxWidth / width)
        guard let small = CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: Int(side.rounded()),
        ] as CFDictionary) else { return nil }
        return UIImage(cgImage: small).jpegData(compressionQuality: quality)
    }

    static func full(quality: Double) -> Data? {
        lock.lock()
        let wait = Date() < retryAt
        lock.unlock()
        if wait { return nil }
        if let data = request(quality) { return data }
        // Not asked again for each picture: a service that does not answer costs a second.
        lock.lock()
        retryAt = Date().addingTimeInterval(30)
        lock.unlock()
        return nil
    }

    private static func request(_ quality: Double) -> Data? {
        typealias Get = @convention(c) (AnyObject, Selector) -> Unmanaged<AnyObject>?
        typealias Number = @convention(c) (AnyObject, Selector) -> Int64
        typealias Encoding = @convention(c) (AnyObject, Selector, NSString, CGFloat) -> Unmanaged<AnyObject>?
        typealias Request = @convention(c) (AnyObject, Selector, Int64, CGRect, AnyObject) -> Unmanaged<AnyObject>?
        typealias Ask = @convention(c) (AnyObject, Selector, AnyObject, @escaping @convention(block) (AnyObject?, NSError?) -> Void) -> Void
        let alloc = NSSelectorFromString("alloc")
        let shared = NSSelectorFromString("sharedSession")
        let daemon = NSSelectorFromString("daemonProxy")
        let display = NSSelectorFromString("displayID")
        let encode = NSSelectorFromString("initWithUniformTypeIdentifier:compressionQuality:")
        let ask = NSSelectorFromString("initWithScreenID:rect:encoding:")
        let screen = XCUIScreen.main
        guard let send,
            let sessions = NSClassFromString("XCTRunnerDaemonSession"), class_getClassMethod(sessions, shared) != nil,
            class_getInstanceMethod(sessions, daemon) != nil,
            let encodings = NSClassFromString("XCTImageEncoding"), class_getInstanceMethod(encodings, encode) != nil,
            let requests = NSClassFromString("XCTScreenshotRequest"), class_getInstanceMethod(requests, ask) != nil,
            screen.responds(to: display)
        else { return nil }
        let get = unsafeBitCast(send, to: Get.self)
        // `init` takes over what `alloc` made, and gives back an object that is ours.
        guard let session = get(sessions, shared)?.takeUnretainedValue(),
            let proxy = get(session, daemon)?.takeUnretainedValue(),
            let blankEncoding = get(encodings, alloc)?.takeUnretainedValue(),
            let encoding = unsafeBitCast(send, to: Encoding.self)(blankEncoding, encode, "public.jpeg", quality)?.takeRetainedValue(),
            let blankRequest = get(requests, alloc)?.takeUnretainedValue(),
            let request = unsafeBitCast(send, to: Request.self)(
                blankRequest, ask, unsafeBitCast(send, to: Number.self)(screen, display), .null, encoding)?.takeRetainedValue()
        else { return nil }
        let answer = Answer()
        unsafeBitCast(send, to: Ask.self)(proxy, NSSelectorFromString("_XCT_requestScreenshot:withReply:"), request) { image, _ in
            let data = NSSelectorFromString("data")
            answer.set(image.flatMap { $0.responds(to: data) ? get($0, data)?.takeUnretainedValue() as? Data : nil })
        }
        return answer.wait(1)
    }

    /// A reply that may come after nobody waits for it any more.
    private final class Answer {
        private let lock = NSLock()
        private let came = DispatchSemaphore(value: 0)
        private var data: Data?

        func set(_ d: Data?) {
            lock.lock()
            data = d
            lock.unlock()
            came.signal()
        }

        func wait(_ seconds: Double) -> Data? {
            guard came.wait(timeout: .now() + seconds) == .success else { return nil }
            lock.lock()
            defer { lock.unlock() }
            return data
        }
    }
}

/// A video of the screen made of screenshots, with a short rest between them so that requests
/// get their turn.
final class Film {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("orbit-\(UUID().uuidString).mp4")
    private let writer: AVAssetWriter
    private let input: AVAssetWriterInput
    private let adaptor: AVAssetWriterInputPixelBufferAdaptor
    private let size: CGSize
    private let began = Date()
    private let lock = NSLock()
    private var stopping = false
    private var ended = false
    private var finished = false

    init() throws {
        let first = XCUIScreen.main.screenshot().image
        let px = CGSize(width: first.size.width * first.scale, height: first.size.height * first.scale)
        // The encoder wants even sizes.
        let ratio = min(1, 1280 / max(px.width, px.height))
        size = CGSize(width: (px.width * ratio / 2).rounded() * 2, height: (px.height * ratio / 2).rounded() * 2)
        writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
        input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: Int(size.width),
            AVVideoHeightKey: Int(size.height),
        ])
        input.expectsMediaDataInRealTime = true
        adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: Int(size.width),
            kCVPixelBufferHeightKey as String: Int(size.height),
        ])
        writer.add(input)
        guard writer.startWriting() else {
            throw Server.Failure(description: "the video cannot be written: \(writer.error?.localizedDescription ?? "unknown")")
        }
        writer.startSession(atSourceTime: .zero)
        add(first)
        Thread.detachNewThread { [self] in
            while !flag({ stopping }) {
                let started = Date()
                let quick = autoreleasepool {
                    let picture = ScreenGrab.jpeg(maxWidth: 1280, quality: 0.8).flatMap { UIImage(data: $0) }
                    add(picture ?? XCUIScreen.main.screenshot().image)
                    return picture != nil
                }
                // Up to 20 a second. XCTest's own screenshots hold requests up: a full rest after each.
                Thread.sleep(forTimeInterval: quick ? max(0.005, 0.05 + started.timeIntervalSinceNow) : 0.08)
            }
            lock.lock()
            ended = true
            lock.unlock()
        }
    }

    private func flag(_ read: () -> Bool) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return read()
    }

    /// Append a picture at the present time, fitted into the video (the screen may have turned).
    private func add(_ image: UIImage) {
        guard input.isReadyForMoreMediaData, let pool = adaptor.pixelBufferPool else { return }
        var made: CVPixelBuffer?
        CVPixelBufferPoolCreatePixelBuffer(nil, pool, &made)
        guard let buffer = made else { return }
        CVPixelBufferLockBaseAddress(buffer, [])
        if let g = CGContext(
            data: CVPixelBufferGetBaseAddress(buffer), width: Int(size.width), height: Int(size.height),
            bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
        ) {
            g.setFillColor(UIColor.black.cgColor)
            g.fill(CGRect(origin: .zero, size: size))
            // UIKit draws from the top.
            g.translateBy(x: 0, y: size.height)
            g.scaleBy(x: 1, y: -1)
            let fit = min(size.width / image.size.width, size.height / image.size.height)
            let shown = CGSize(width: image.size.width * fit, height: image.size.height * fit)
            UIGraphicsPushContext(g)
            image.draw(in: CGRect(
                x: (size.width - shown.width) / 2, y: (size.height - shown.height) / 2,
                width: shown.width, height: shown.height))
            UIGraphicsPopContext()
        }
        CVPixelBufferUnlockBaseAddress(buffer, [])
        adaptor.append(buffer, withPresentationTime: CMTime(seconds: Date().timeIntervalSince(began), preferredTimescale: 600))
    }

    private func stop() {
        lock.lock()
        stopping = true
        lock.unlock()
        let limit = Date().addingTimeInterval(5)
        while !flag({ ended }) && Date() < limit {
            RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        }
    }

    /// End the video and return its size in bytes. Asking again is fine.
    func finish() throws -> Int {
        if !finished {
            finished = true
            stop()
            input.markAsFinished()
            writer.endSession(atSourceTime: CMTime(seconds: Date().timeIntervalSince(began), preferredTimescale: 600))
            let written = DispatchSemaphore(value: 0)
            writer.finishWriting { written.signal() }
            _ = written.wait(timeout: .now() + 20)
        }
        guard writer.status == .completed else {
            throw Server.Failure(description: "the video could not be finished: \(writer.error?.localizedDescription ?? "unknown"); film again")
        }
        return (try FileManager.default.attributesOfItem(atPath: url.path)[.size] as? NSNumber)?.intValue ?? 0
    }

    func drop() {
        if !finished {
            stop()
            writer.cancelWriting()
        }
        try? FileManager.default.removeItem(at: url)
    }
}
