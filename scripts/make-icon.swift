// Draws Scry's app icon (1024×1024 PNG): "{S}", an italic serif S in warm ivory between blue
// monospaced braces, on a charcoal macOS-style rounded square. Usage: swift scripts/make-icon.swift <out.png>
// The master lives at crates/scry-app/assets/icon/scry-1024.png; scripts/bundle.sh makes the .icns.
import AppKit
import CoreText

let size: CGFloat = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size), pixelsHigh: Int(size), bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                           bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let ctx = NSGraphicsContext.current!.cgContext
let space = CGColorSpaceCreateDeviceRGB()

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(red: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
            blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
}
func gradient(_ colors: [CGColor], _ locations: [CGFloat]) -> CGGradient {
    CGGradient(colorsSpace: space, colors: colors as CFArray, locations: locations)!
}

// Apple's icon grid: an 824-pt rounded square centred in the 1024 canvas.
let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
let tilePath = CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil)

// Drop shadow under the tile.
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 30, color: color(0x000000, 0.35))
ctx.addPath(tilePath)
ctx.setFillColor(color(0x16161b))
ctx.fillPath()
ctx.restoreGState()

// Charcoal tile: lighter at the top, with a faint rim of light along the upper edge.
ctx.saveGState()
ctx.addPath(tilePath)
ctx.clip()
ctx.drawLinearGradient(gradient([color(0x2a2a33), color(0x0f0f13)], [0, 1]),
                       start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])
ctx.restoreGState()

ctx.saveGState()
ctx.addPath(CGPath(roundedRect: tile.insetBy(dx: 1.5, dy: 1.5), cornerWidth: 183.5, cornerHeight: 183.5, transform: nil))
ctx.setLineWidth(3)
ctx.replacePathWithStrokedPath()
ctx.clip()
ctx.drawLinearGradient(gradient([color(0xffffff, 0.18), color(0xffffff, 0)], [0, 0.5]),
                       start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])
ctx.restoreGState()

// The mark, "{S}": an italic serif S (New York) between monospaced braces (SF Mono). Each glyph is
// drawn as an outline so it can take a gradient.
func outline(_ text: String, _ font: NSFont, slant degrees: CGFloat = 0) -> CGPath {
    var glyph = CGGlyph(0)
    var character = UniChar((text as NSString).character(at: 0))
    CTFontGetGlyphsForCharacters(font as CTFont, &character, &glyph, 1)
    var skew = CGAffineTransform(a: 1, b: 0, c: tan(degrees * .pi / 180), d: 1, tx: 0, ty: 0)
    return CTFontCreatePathForGlyph(font as CTFont, glyph, nil)!.copy(using: &skew)!
}
func moved(_ path: CGPath, _ dx: CGFloat, _ dy: CGFloat) -> CGPath {
    var t = CGAffineTransform(translationX: dx, y: dy)
    return path.copy(using: &t)!
}

let base = NSFont.systemFont(ofSize: 470)
let serif = NSFont(descriptor: base.fontDescriptor.withDesign(.serif) ?? base.fontDescriptor, size: 470) ?? base
let italic = NSFontManager.shared.convert(serif, toHaveTrait: .italicFontMask)
let mono = NSFont.monospacedSystemFont(ofSize: 360, weight: .medium)

// New York's italic S barely leans at display sizes, so give it a gentle 12° slant.
var letter = outline("S", italic, slant: 12)
var open = outline("{", mono)
var close = outline("}", mono)

// Lay the three out by their ink, with even gaps, and centre the group on the tile.
let gap: CGFloat = 26
let (sBox, oBox, cBox) = (letter.boundingBoxOfPath, open.boundingBoxOfPath, close.boundingBoxOfPath)
let total = oBox.width + gap + sBox.width + gap + cBox.width
let left = 512 - total / 2
open = moved(open, left - oBox.minX, 512 - oBox.midY)
letter = moved(letter, left + oBox.width + gap - sBox.minX, 512 - sBox.midY)
close = moved(close, left + oBox.width + gap + sBox.width + gap - cBox.minX, 512 - cBox.midY)

// Fill a path with a diagonal gradient, over a soft shadow so it sits on the tile.
func draw(_ path: CGPath, _ colors: [CGColor], shadow: CGColor) {
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 24, color: color(0x000000, 0.45))
    ctx.addPath(path)
    ctx.setFillColor(shadow)
    ctx.fillPath()
    ctx.restoreGState()

    ctx.saveGState()
    ctx.addPath(path)
    ctx.clip()
    let box = path.boundingBoxOfPath
    ctx.drawLinearGradient(gradient(colors, [0, 0.55, 1][..<colors.count].map { $0 }),
                           start: CGPoint(x: box.minX, y: box.maxY), end: CGPoint(x: box.maxX, y: box.minY), options: [])
    ctx.restoreGState()
}
let blue = [color(0x8fb2ff), color(0x5b8cff), color(0x3d6be0)]
draw(open, blue, shadow: color(0x4f7ff0))
draw(close, blue, shadow: color(0x4f7ff0))
// Warm ivory, lighter at the top left.
draw(letter, [color(0xfbf5ea), color(0xe6dcc6), color(0xc9bb9e)], shadow: color(0xe9e0cd))

NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
print("wrote \(out)")
