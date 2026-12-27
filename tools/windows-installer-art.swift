// Draws the pictures the two Windows installers have room for:
//
//   swift tools/windows-installer-art.swift packaging/windows
//
//   setup.exe (NSIS)  nsis-sidebar.bmp 164x314   welcome and finish pages
//                     nsis-header.bmp  150x57    every page between
//   .msi (WiX)        wix-dialog.bmp   493x312   welcome and finish pages, behind the text
//                     wix-banner.bmp   493x58    every page between, behind the title
//
// The sizes are the ones tauri's config names. WiX writes black text over its two, so everything but
// the logo's own part of them is white. BMP here is the plain 24-bit kind: both tools want that one.

import AppKit

let out = URL(fileURLWithPath: CommandLine.arguments[1])
func picture(_ path: String) -> NSImage { NSImage(contentsOf: out.appendingPathComponent(path))! }
let emblem = picture("../brand/gidifix-emblem.svg")
let name = picture("../brand/gidifix-name.svg")
let app = picture("../../app/src-tauri/icons/icon.png")

func color(_ hex: Int, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(
        srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255,
        alpha: alpha)
}

/// `image`, `wide` across, its middle at x and y.
func place(_ image: NSImage, _ x: CGFloat, _ y: CGFloat, _ wide: CGFloat) {
    let tall = wide * image.size.height / image.size.width
    image.draw(in: NSRect(x: x - wide / 2, y: y - tall / 2, width: wide, height: tall))
}

func dark(_ area: NSRect, glowAt y: CGFloat, _ radius: CGFloat) {
    NSGraphicsContext.saveGraphicsState()
    NSBezierPath(rect: area).addClip()
    color(0x0F1214).setFill()
    area.fill()
    let middle = NSPoint(x: area.midX, y: y)
    NSGradient(colors: [color(0xD4AD66, 0.28), color(0xD4AD66, 0)])!
        .draw(fromCenter: middle, radius: 0, toCenter: middle, radius: radius, options: [])
    NSGraphicsContext.restoreGraphicsState()
}

/// The tall panel: the company above, what is being installed below.
func panel(_ height: CGFloat) {
    let wide = 164.0
    dark(NSRect(x: 0, y: 0, width: wide, height: height), glowAt: height - 100, 150)
    place(emblem, wide / 2, height - 92, 128)
    place(name, wide / 2, height - 184, 108)
    color(0x2A2F35).setFill()
    NSRect(x: 0, y: 74, width: wide, height: 1).fill()
    place(app, 34, 37, 38)
    NSAttributedString(
        string: "KestremDM",
        attributes: [.font: NSFont.systemFont(ofSize: 15, weight: .semibold), .foregroundColor: color(0xEFE9DD)]
    ).draw(at: NSPoint(x: 61, y: 28))
}

/// The low tile: only the mark and the name, for there is no room for more.
func tile(_ area: NSRect) {
    dark(area, glowAt: area.midY, 80)
    place(emblem, area.minX + 32, area.midY, 48)
    place(name, area.minX + 100, area.midY, 76)
}

func save(_ file: String, _ wide: Int, _ tall: Int, _ draw: () -> Void) throws {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: wide, pixelsHigh: tall, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
        isPlanar: false, colorSpaceName: .calibratedRGB, bytesPerRow: 0, bitsPerPixel: 0)!.retagging(with: .sRGB)!
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    NSGraphicsContext.current!.imageInterpolation = .high
    NSColor.white.setFill()
    NSRect(x: 0, y: 0, width: wide, height: tall).fill()
    draw()
    NSGraphicsContext.current!.flushGraphics()

    func le<T: FixedWidthInteger>(_ value: T) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
    let row = (wide * 3 + 3) / 4 * 4
    var bytes = Data("BM".utf8) + le(UInt32(54 + row * tall)) + le(UInt32(0)) + le(UInt32(54))
    bytes += le(UInt32(40)) + le(Int32(wide)) + le(Int32(tall)) + le(UInt16(1)) + le(UInt16(24))
    bytes += le(UInt32(0)) + le(UInt32(row * tall)) + le(Int32(2835)) + le(Int32(2835)) + le(UInt32(0)) + le(UInt32(0))
    for y in (0..<tall).reversed() {
        let line = rep.bitmapData! + y * rep.bytesPerRow
        for x in 0..<wide { bytes += Data([line[x * 4 + 2], line[x * 4 + 1], line[x * 4]]) }
        bytes += Data(count: row - wide * 3)
    }
    try bytes.write(to: out.appendingPathComponent(file))
}

try save("nsis-sidebar.bmp", 164, 314) { panel(314) }
try save("nsis-header.bmp", 150, 57) { tile(NSRect(x: 0, y: 0, width: 150, height: 57)) }
try save("wix-dialog.bmp", 493, 312) { panel(312) }
// Its subtitle may run to 406 of the 493 (25 + 280 of the dialog's 370 units), so only the mark fits.
try save("wix-banner.bmp", 493, 58) {
    dark(NSRect(x: 415, y: 0, width: 78, height: 58), glowAt: 29, 60)
    place(emblem, 454, 29, 52)
}
