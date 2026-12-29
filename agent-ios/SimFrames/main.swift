// orbit-simframes: streams an iOS simulator's screen for the live preview, and moves a finger on
// it as the person does.
//
// Reads the simulator's framebuffer (an IOSurface) through CoreSimulator on the Mac, the way
// Xcode's Simulator app shows it, and sends touches the way that app does (SimulatorKit). Both
// are private frameworks; when they change, this tool says so and Orbit falls back to the XCTest
// helper.
//
//   orbit-simframes <udid> <developer dir> <max width px> <max fps>
//
// stdout: frames, sent only when the picture changed: width and height (4 bytes each,
// little-endian), then the pixels (BGRA, width * 4 bytes a row).
// stdin: `D x y` finger down, `M x y` move, `U x y` up; x and y go from 0 to 1. The finger is
// lifted and the tool exits when stdin closes (the parent ended), so it never outlives Orbit.
// stderr: `touch ready` or `touch failed: <why>`, and one line when the tool gives up.

import Accelerate
import CoreGraphics
import Foundation
import IOSurface
import ObjectiveC

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8) ?? Data())
    exit(1)
}

let args = CommandLine.arguments
guard args.count == 5, let maxWidth = Int(args[3]), let maxFps = Double(args[4]) else {
    fail("usage: orbit-simframes <udid> <developer dir> <max width> <max fps>")
}
let udid = args[1].uppercased()
let developerDir = args[2]

guard dlopen("/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator", RTLD_NOW) != nil else {
    fail("CoreSimulator is not installed; open Xcode once to finish its setup")
}

func call(_ target: AnyObject, _ selector: String, _ a: Any? = nil, _ b: Any? = nil) -> AnyObject? {
    let sel = NSSelectorFromString(selector)
    guard target.responds(to: sel) else { return nil }
    return target.perform(sel, with: a, with: b)?.takeUnretainedValue()
}

func findDevice() -> AnyObject {
    guard let contextClass = NSClassFromString("SimServiceContext"),
        let context = call(contextClass as AnyObject, "sharedServiceContextForDeveloperDir:error:", developerDir, nil),
        let set = call(context, "defaultDeviceSetWithError:", nil),
        let devices = call(set, "devices") as? [AnyObject]
    else { fail("CoreSimulator did not answer; this Xcode may be unsupported for the fast preview") }
    guard let device = devices.first(where: { (call($0, "UDID") as? NSUUID)?.uuidString == udid }) else {
        fail("no simulator \(udid)")
    }
    return device
}

/// The simulator's main screen surface, or nil when it has none (not booted).
func findSurface(_ device: AnyObject) -> IOSurface? {
    guard let io = call(device, "io"), let ports = call(io, "ioPorts") as? [AnyObject] else { return nil }
    for port in ports {
        guard let descriptor = call(port, "descriptor") else { continue }
        if let surface = call(descriptor, "framebufferSurface") as? IOSurface {
            return surface
        }
    }
    return nil
}

let device = findDevice()

/// The finger on the simulator's screen.
final class Finger {
    private typealias Make = @convention(c) (
        UnsafePointer<CGPoint>, UnsafePointer<CGPoint>?, UInt32, UInt, CGSize, UInt32
    ) -> UnsafeMutableRawPointer?
    private typealias Send = @convention(c) (
        AnyObject, Selector, UnsafeMutableRawPointer, Bool, DispatchQueue?, AnyObject?
    ) -> Void
    /// The touch screen, and the mouse events that stand for touching it.
    private static let screen: UInt32 = 0x32
    private static let down: UInt = 1
    private static let up: UInt = 2
    private static let dragged: UInt = 6

    private let client: AnyObject
    private let make: Make
    private let send: Send
    private let selector = NSSelectorFromString("sendWithMessage:freeWhenDone:completionQueue:completion:")
    private var at: CGPoint?

    /// The reason when this Xcode cannot do it.
    static func create(_ device: AnyObject) -> (Finger?, String) {
        let contents = URL(fileURLWithPath: developerDir).deletingLastPathComponent().path
        let places = ["\(contents)/SharedFrameworks", "\(developerDir)/Library/PrivateFrameworks"]
        guard let kit = places.lazy.compactMap({ dlopen("\($0)/SimulatorKit.framework/SimulatorKit", RTLD_NOW) }).first,
            let function = dlsym(kit, "IndigoHIDMessageForMouseNSEvent"),
            let type = NSClassFromString("SimulatorKit.SimDeviceLegacyHIDClient") as? NSObject.Type
        else { return (nil, "SimulatorKit has no touch input") }
        let start = NSSelectorFromString("initWithDevice:error:")
        let send = NSSelectorFromString("sendWithMessage:freeWhenDone:completionQueue:completion:")
        guard type.instancesRespond(to: start), let sender = type.instanceMethod(for: send) else {
            return (nil, "SimulatorKit's touch input has changed")
        }
        guard let memory = call(type, "alloc"), let client = call(memory, "initWithDevice:error:", device, nil) else {
            return (nil, "the simulator takes no touches")
        }
        return (Finger(client, unsafeBitCast(function, to: Make.self), unsafeBitCast(sender, to: Send.self)), "")
    }

    private init(_ client: AnyObject, _ make: @escaping Make, _ send: @escaping Send) {
        self.client = client
        self.make = make
        self.send = send
    }

    private func touch(_ event: UInt, _ point: CGPoint) {
        var p = point
        // Nil: two moves within a 60th of a second, which the simulator would not show.
        guard let message = make(&p, nil, Finger.screen, event, CGSize(width: 1, height: 1), 0) else { return }
        send(client, selector, message, true, nil, nil)
    }

    func handle(_ line: Substring) {
        let part = line.split(separator: " ")
        guard part.count == 3, let x = Double(part[1]), let y = Double(part[2]) else { return }
        let p = CGPoint(x: min(max(x, 0), 0.9999), y: min(max(y, 0), 0.9999))
        switch part[0] {
        case "D":
            lift()
            at = p
            touch(Finger.down, p)
        case "M" where at != nil:
            at = p
            touch(Finger.dragged, p)
        case "U" where at != nil:
            at = nil
            touch(Finger.up, p)
        default: break
        }
    }

    func lift() {
        if let p = at {
            at = nil
            touch(Finger.up, p)
        }
    }
}

Thread.detachNewThread {
    let (finger, why) = Finger.create(device)
    FileHandle.standardError.write(Data((finger == nil ? "touch failed: \(why)\n" : "touch ready\n").utf8))
    var text = ""
    while true {
        let data = FileHandle.standardInput.availableData
        if data.isEmpty {
            finger?.lift()
            usleep(50_000)
            exit(0)
        }
        text += String(decoding: data, as: UTF8.self)
        while let end = text.firstIndex(of: "\n") {
            finger?.handle(text[..<end])
            text.removeSubrange(...end)
        }
    }
}

/// The header and the pixels, scaled down to the width asked for.
func picture(_ surface: IOSurface) -> Data? {
    IOSurfaceLock(surface, .readOnly, nil)
    defer { IOSurfaceUnlock(surface, .readOnly, nil) }
    let w = IOSurfaceGetWidth(surface)
    let h = IOSurfaceGetHeight(surface)
    guard w > 0, h > 0 else { return nil }
    let ow = maxWidth > 0 ? min(maxWidth, w) : w
    let oh = max(1, h * ow / w)
    var out = Data(count: 8 + ow * oh * 4)
    let ok = out.withUnsafeMutableBytes { (raw: UnsafeMutableRawBufferPointer) -> Bool in
        guard let base = raw.baseAddress else { return false }
        base.storeBytes(of: UInt32(ow).littleEndian, as: UInt32.self)
        base.storeBytes(of: UInt32(oh).littleEndian, toByteOffset: 4, as: UInt32.self)
        var from = vImage_Buffer(
            data: IOSurfaceGetBaseAddress(surface), height: vImagePixelCount(h), width: vImagePixelCount(w),
            rowBytes: IOSurfaceGetBytesPerRow(surface))
        var to = vImage_Buffer(
            data: base + 8, height: vImagePixelCount(oh), width: vImagePixelCount(ow), rowBytes: ow * 4)
        return vImageScale_ARGB8888(&from, &to, nil, vImage_Flags(kvImageDoNotTile)) == kvImageNoError
    }
    return ok ? out : nil
}

let stdout = FileHandle.standardOutput
// A little less than a whole interval: waking up takes time, too.
let minGap = 0.8 / max(1, maxFps)
var surface = findSurface(device)
var surfaceCheckedAt = Date()
var lastSeed: UInt32 = 0
var lastFrame = Data()
var lastSentAt = Date.distantPast
var waitingSince = Date()

while true {
    // The surface is replaced on rotation and on reboot: look it up again now and then.
    if surface == nil || Date().timeIntervalSince(surfaceCheckedAt) > 1 {
        let found = findSurface(device)
        if found == nil && surface == nil && Date().timeIntervalSince(waitingSince) > 30 {
            fail("simulator \(udid) shows no screen; boot it (xcrun simctl boot \(udid))")
        }
        if let found, found !== surface { lastSeed = 0 }
        surface = found
        surfaceCheckedAt = Date()
    }
    guard let current = surface else {
        usleep(200_000)
        continue
    }
    let seed = IOSurfaceGetSeed(current)
    let since = Date().timeIntervalSince(lastSentAt)
    if seed == lastSeed {
        // Look less often once the screen rests.
        usleep(since < 2 ? 2_000 : 12_000)
        continue
    }
    if since < minGap {
        usleep(useconds_t(max(500, (minGap - since) * 1_000_000)))
        continue
    }
    lastSeed = seed
    guard let frame = picture(current) else { continue }
    // The seed also moves when nothing visible changed: send only real changes.
    if frame == lastFrame { continue }
    lastFrame = frame
    lastSentAt = Date()
    do {
        try stdout.write(contentsOf: frame)
    } catch {
        exit(0)
    }
}
