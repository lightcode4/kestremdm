// Draws the window of the disk image and writes how Finder shows it:
//
//   swift tools/dmg-window.swift packaging/dmg
//
// Finder keeps a window's look in `.DS_Store`. It is written here byte by byte, not saved by Finder:
// tauri's own dmg step scripts Finder for that, which it skips when CI=true, and a file Finder saved
// also holds where on the developer's disk the image was. tools/dmg.sh copies both results in.

import AppKit

let out = URL(fileURLWithPath: CommandLine.arguments[1])
let size = NSSize(width: 720, height: 480)
let titleBar = 28.0
// Finder's coordinates: from the top left, to the middle of the picture.
let places: [(String, Int, Int)] = [
    ("Applications", 598, 176), ("KestremDM.app", 122, 176), (".background", 360, 720), (".VolumeIcon.icns", 360, 920),
]

// MARK: - the picture

func color(_ hex: Int) -> NSColor {
    NSColor(
        srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: 1)
}

func write(_ text: String, _ font: NSFont, _ ink: NSColor, _ baseline: CGFloat) {
    let line = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: ink])
    line.draw(with: NSRect(x: (size.width - line.size().width) / 2, y: baseline, width: 0, height: 0), options: [])
}

/// The company's own drawing, from packaging/brand.
func logo(_ name: String) -> NSImage { NSImage(contentsOf: out.appendingPathComponent("../brand/\(name)"))! }
let emblem = logo("gidifix-emblem.svg")
let name = logo("gidifix-name.svg")

func glow(_ x: CGFloat, _ y: CGFloat, _ radius: CGFloat, _ strength: CGFloat) {
    let gold = color(0xD4AD66)
    NSGradient(colors: [gold.withAlphaComponent(strength), gold.withAlphaComponent(0)])!
        .draw(fromCenter: NSPoint(x: x, y: y), radius: 0, toCenter: NSPoint(x: x, y: y), radius: radius, options: [])
}

func draw() {
    let (w, h) = (size.width, size.height)
    let middle = h - 176
    // Gidifix: its dark, its gold.
    color(0x0F1214).setFill()
    NSRect(x: 0, y: 0, width: w, height: h).fill()
    glow(w / 2, middle, 330, 0.26)
    glow(122, middle, 150, 0.12)
    glow(598, middle, 150, 0.12)

    let wide = 224.0
    let tall = wide * emblem.size.height / emblem.size.width
    emblem.draw(in: NSRect(x: (w - wide) / 2, y: middle - tall / 2, width: wide, height: tall))
    let long = 178.0
    name.draw(in: NSRect(x: (w - long) / 2, y: 122, width: long, height: long * name.size.height / name.size.width))

    // From here to there, through the emblem, brighter on the way.
    for (start, tones) in [(201.0, [0.35, 0.55, 0.75]), (485.0, [0.75, 0.9, 1.0])] {
        for (step, tone) in tones.enumerated() {
            let x = start + CGFloat(step) * 12
            let head = NSBezierPath()
            head.move(to: NSPoint(x: x, y: middle + 9))
            head.line(to: NSPoint(x: x + 9, y: middle))
            head.line(to: NSPoint(x: x, y: middle - 9))
            head.lineWidth = 3.5
            head.lineCapStyle = .round
            head.lineJoinStyle = .round
            color(0xE9C983).withAlphaComponent(tone).setStroke()
            head.stroke()
        }
    }

    // Finder writes the names under the icons in black or in white, as it likes. On this gold both can be read.
    for (x, wide) in [(122.0, 104.0), (598.0, 118.0)] {
        color(0x94723A).setFill()
        NSBezierPath(roundedRect: NSRect(x: x - wide / 2, y: middle - 96, width: wide, height: 24), xRadius: 12, yRadius: 12)
            .fill()
    }

    color(0x2A2F35).setFill()
    NSRect(x: 0, y: 96, width: w, height: 1).fill()
    write("Drag KestremDM onto Applications", .systemFont(ofSize: 17, weight: .semibold), color(0xEFE9DD), 60)
    write(
        "If macOS stops it the first time, open System Settings, Privacy & Security, and click Open Anyway.",
        .systemFont(ofSize: 12), color(0xA8A194), 33)
}

let reps = [1, 2].map { scale -> NSBitmapImageRep in
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: Int(size.width) * scale, pixelsHigh: Int(size.height) * scale, bitsPerSample: 8,
        samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .calibratedRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        .retagging(with: .sRGB)!
    rep.size = size
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    draw()
    return rep
}
try NSBitmapImageRep.representationOfImageReps(in: reps, using: .tiff, properties: [.compressionMethod: 5])!
    .write(to: out.appendingPathComponent("window.tiff"))

// MARK: - bytes

func be<T: FixedWidthInteger>(_ value: T) -> Data { withUnsafeBytes(of: value.bigEndian) { Data($0) } }
func ascii(_ text: String) -> Data { Data(text.utf8) }
func wide(_ text: String) -> Data { text.utf16.reduce(into: Data()) { $0 += be($1) } }
func pascal(_ text: String, _ room: Int) -> Data {
    let bytes = ascii(text)
    return Data([UInt8(bytes.count)]) + bytes + Data(count: room - 1 - bytes.count)
}

/// Where the picture is, as an alias. It has no numbers of a certain disk, so it is found by its path.
func alias(volume: String, folder: String, file: String) -> Data {
    var body = be(Int16(0)) + pascal(volume, 28) + be(UInt32(0)) + ascii("H+") + be(Int16(5)) + be(UInt32(0))
    body += pascal(file, 64) + be(UInt32(0)) + be(UInt32(0)) + Data(count: 8)
    body += be(Int16(-1)) + be(Int16(-1)) + be(UInt32(0)) + Data(count: 12)
    func tag(_ number: Int16, _ data: Data) {
        body += be(number) + be(UInt16(data.count)) + data + Data(count: data.count % 2)
    }
    tag(0, ascii(folder))
    tag(2, ascii("\(volume):\(folder):\(file)"))
    tag(14, be(UInt16(file.utf16.count)) + wide(file))
    tag(15, be(UInt16(volume.utf16.count)) + wide(volume))
    tag(18, ascii("/\(folder)/\(file)"))
    tag(19, ascii("/Volumes/\(volume)"))
    tag(-1, Data())
    return Data(count: 4) + be(UInt16(body.count + 8)) + be(UInt16(2)) + body
}

func plist(_ value: [String: Any]) throws -> Data {
    try PropertyListSerialization.data(fromPropertyList: value, format: .binary, options: 0)
}

func record(_ name: String, _ code: String, _ kind: String, _ data: Data) -> Data {
    be(UInt32(name.utf16.count)) + wide(name) + ascii(code) + ascii(kind) + data
}
func blob(_ data: Data) -> Data { be(UInt32(data.count)) + data }

let window: [String: Any] = [
    "WindowBounds": "{{200, 200}, {\(Int(size.width)), \(Int(size.height + titleBar))}}", "ShowSidebar": false,
    "ShowToolbar": false, "ShowStatusBar": false, "ShowPathbar": false, "ShowTabView": false,
    "ContainerShowSidebar": false,
]
let icons: [String: Any] = [
    "viewOptionsVersion": 1, "arrangeBy": "none", "iconSize": 128.0, "textSize": 14.0, "gridSpacing": 100.0,
    "gridOffsetX": 0.0, "gridOffsetY": 0.0, "labelOnBottom": true, "showIconPreview": true, "showItemInfo": false,
    "backgroundType": 2, "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0,
    "backgroundImageAlias": alias(volume: "KestremDM", folder: ".background", file: "window.tiff"),
]
var records = [
    record(".", "bwsp", "blob", blob(try plist(window))), record(".", "icvp", "blob", blob(try plist(icons))),
    record(".", "vSrn", "long", be(UInt32(1))),
]
for (name, x, y) in places.sorted(by: { $0.0.lowercased() < $1.0.lowercased() }) {
    records.append(
        record(name, "Iloc", "blob", blob(be(UInt32(x)) + be(UInt32(y)) + be(UInt32.max) + be(UInt32(0xFFFF_0000)))))
}

// One leaf of a tree, in a file that is a small allocator: the map at 0x800, the leaf at 0x1000.
let leaf = be(UInt32(0)) + be(UInt32(records.count)) + records.reduce(Data(), +)
precondition(leaf.count <= 0x1000)
let blocks: [UInt32] = [0x800 | 11, 0x20 | 5, 0x1000 | 12]
var map = be(UInt32(blocks.count)) + be(UInt32(0)) + blocks.map { be($0) }.reduce(Data(), +)
map += Data(count: (256 - blocks.count) * 4) + be(UInt32(1)) + Data([4]) + ascii("DSDB") + be(UInt32(1))
for power in 0..<32 {
    let isFree = (6...10).contains(power) || (13...30).contains(power)
    map += isFree ? be(UInt32(1)) + be(UInt32(1) << power) : be(UInt32(0))
}
var file = Data(count: 0x2000)
func put(_ data: Data, at start: Int) { file.replaceSubrange(start..<start + data.count, with: data) }
put(ascii("Bud1") + be(UInt32(0x800)) + be(UInt32(0x800)) + be(UInt32(0x800)), at: 0)
put(be(UInt32(2)) + be(UInt32(0)) + be(UInt32(records.count)) + be(UInt32(1)) + be(UInt32(0x1000)), at: 0x20)
put(map, at: 0x800)
put(leaf, at: 0x1000)
try (be(UInt32(1)) + file).write(to: out.appendingPathComponent("window.DS_Store"))
