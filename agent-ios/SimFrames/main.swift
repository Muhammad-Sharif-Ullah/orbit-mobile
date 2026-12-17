// orbit-simframes: streams an iOS simulator's screen as JPEG frames, for the live preview.
//
// Reads the simulator's framebuffer (an IOSurface) through CoreSimulator on the Mac, the way
// Xcode's Simulator app shows it: 60 updates a second at ~9 ms per encoded frame, against
// ~190 ms for one XCTest screenshot. CoreSimulator is a private framework; when it changes,
// this tool exits with a message and Orbit falls back to the XCTest helper's /frame.
//
//   orbit-simframes <udid> <developer dir> <max width px> <jpeg quality 1-100> <max fps>
//
// stdout: frames, each a 4-byte big-endian length and that many JPEG bytes; a frame is sent
// only when the picture changed. stderr: one line on failure. Exits when stdin closes (the
// parent ended), so it never outlives Orbit.

import CoreGraphics
import Foundation
import ImageIO
import IOSurface
import ObjectiveC
import UniformTypeIdentifiers

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8) ?? Data())
    exit(1)
}

let args = CommandLine.arguments
guard args.count == 6, let maxWidth = Int(args[3]), let quality = Double(args[4]), let maxFps = Double(args[5]) else {
    fail("usage: orbit-simframes <udid> <developer dir> <max width> <quality> <max fps>")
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

/// The simulator's main screen surface, or nil when it has none (not booted).
func findSurface() -> IOSurface? {
    guard let contextClass = NSClassFromString("SimServiceContext"),
        let context = call(contextClass as AnyObject, "sharedServiceContextForDeveloperDir:error:", developerDir, nil),
        let set = call(context, "defaultDeviceSetWithError:", nil),
        let devices = call(set, "devices") as? [AnyObject]
    else { fail("CoreSimulator did not answer; this Xcode may be unsupported for the fast preview") }
    guard let device = devices.first(where: { (call($0, "UDID") as? NSUUID)?.uuidString == udid }) else {
        fail("no simulator \(udid)")
    }
    guard let io = call(device, "io"), let ports = call(io, "ioPorts") as? [AnyObject] else { return nil }
    for port in ports {
        guard let descriptor = call(port, "descriptor") else { continue }
        if let surface = call(descriptor, "framebufferSurface") as? IOSurface {
            return surface
        }
    }
    return nil
}

// Exit as soon as the parent goes away.
Thread.detachNewThread {
    while true {
        let data = FileHandle.standardInput.availableData
        if data.isEmpty { exit(0) }
    }
}

let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
let littleBGRA = CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
let littleBGRX = CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue

func encode(_ surface: IOSurface) -> Data? {
    IOSurfaceLock(surface, .readOnly, nil)
    defer { IOSurfaceUnlock(surface, .readOnly, nil) }
    let w = IOSurfaceGetWidth(surface)
    let h = IOSurfaceGetHeight(surface)
    guard w > 0, h > 0,
        let source = CGContext(data: IOSurfaceGetBaseAddress(surface), width: w, height: h, bitsPerComponent: 8,
            bytesPerRow: IOSurfaceGetBytesPerRow(surface), space: colorSpace, bitmapInfo: littleBGRA),
        let full = source.makeImage()
    else { return nil }
    let ow = maxWidth > 0 ? min(maxWidth, w) : w
    let oh = max(1, h * ow / w)
    guard let small = CGContext(data: nil, width: ow, height: oh, bitsPerComponent: 8, bytesPerRow: 0,
        space: colorSpace, bitmapInfo: littleBGRX)
    else { return nil }
    small.interpolationQuality = .medium
    small.draw(full, in: CGRect(x: 0, y: 0, width: ow, height: oh))
    guard let image = small.makeImage() else { return nil }
    let out = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: quality / 100] as CFDictionary)
    guard CGImageDestinationFinalize(dest) else { return nil }
    return out as Data
}

let stdout = FileHandle.standardOutput
let minGap = 1.0 / max(1, maxFps)
var surface = findSurface()
var surfaceCheckedAt = Date()
var lastSeed: UInt32 = 0
var lastFrame = Data()
var lastSentAt = Date.distantPast
var waitingSince = Date()

while true {
    // The surface is replaced on rotation and on reboot: look it up again now and then.
    if surface == nil || Date().timeIntervalSince(surfaceCheckedAt) > 1 {
        let found = findSurface()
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
    if seed == lastSeed || since < minGap {
        usleep(seed == lastSeed ? 4_000 : useconds_t(max(1_000, (minGap - since) * 1_000_000)))
        continue
    }
    lastSeed = seed
    guard let jpeg = encode(current) else { continue }
    // The seed also moves when nothing visible changed: send only real changes.
    if jpeg == lastFrame { continue }
    lastFrame = jpeg
    lastSentAt = Date()
    var length = UInt32(jpeg.count).bigEndian
    let header = Data(bytes: &length, count: 4)
    do {
        try stdout.write(contentsOf: header + jpeg)
    } catch {
        exit(0)
    }
}
