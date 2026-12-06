// Draws Scry's app icon (1024×1024 PNG): a crystal ball holding diff lines, on a dark macOS-style
// rounded square. Usage: swift scripts/make-icon.swift <out.png>
import AppKit

let size: CGFloat = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size), pixelsHigh: Int(size), bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                           bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let ctx = NSGraphicsContext.current!.cgContext

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(red: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
            blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
}

// Apple's icon grid: an 824-pt rounded square centred in the 1024 canvas.
let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
let tilePath = CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 30, color: color(0x000000, 0.35))
ctx.addPath(tilePath)
ctx.setFillColor(color(0x15151d))
ctx.fillPath()
ctx.restoreGState()

ctx.saveGState()
ctx.addPath(tilePath)
ctx.clip()
let space = CGColorSpaceCreateDeviceRGB()
let background = CGGradient(colorsSpace: space, colors: [color(0x2a2a3a), color(0x101018)] as CFArray, locations: [0, 1])!
ctx.drawLinearGradient(background, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])

// The ball's stand.
let stand = CGMutablePath()
stand.move(to: CGPoint(x: 352, y: 218))
stand.addLine(to: CGPoint(x: 672, y: 218))
stand.addLine(to: CGPoint(x: 600, y: 300))
stand.addLine(to: CGPoint(x: 424, y: 300))
stand.closeSubpath()
ctx.addPath(stand)
ctx.setFillColor(color(0x3a3a4c))
ctx.fillPath()

// The ball: glow, then a radial gradient sphere.
let center = CGPoint(x: 512, y: 560)
let radius: CGFloat = 270
let glow = CGGradient(colorsSpace: space, colors: [color(0x5b8cff, 0.45), color(0x5b8cff, 0)] as CFArray, locations: [0, 1])!
ctx.drawRadialGradient(glow, startCenter: center, startRadius: radius * 0.8, endCenter: center, endRadius: radius * 1.45, options: [])
let sphere = CGGradient(colorsSpace: space, colors: [color(0x6fa8ff), color(0x3b4fd8), color(0x1b1a5e)] as CFArray, locations: [0, 0.55, 1])!
ctx.saveGState()
ctx.addEllipse(in: CGRect(x: center.x - radius, y: center.y - radius, width: radius * 2, height: radius * 2))
ctx.clip()
ctx.drawRadialGradient(sphere, startCenter: CGPoint(x: center.x - 80, y: center.y + 100), startRadius: 0,
                       endCenter: center, endRadius: radius, options: [.drawsAfterEndLocation])

// Diff lines inside the ball: removed (red), added (green), unchanged (light).
func bar(_ y: CGFloat, _ x: CGFloat, _ width: CGFloat, _ fill: CGColor) {
    let rect = CGRect(x: x, y: y, width: width, height: 44)
    ctx.addPath(CGPath(roundedRect: rect, cornerWidth: 22, cornerHeight: 22, transform: nil))
    ctx.setFillColor(fill)
    ctx.fillPath()
}
bar(660, 352, 250, color(0xe2e6ff, 0.85))
bar(590, 352, 320, color(0xf14c4c))
bar(520, 352, 280, color(0x3fd68a))
bar(450, 352, 210, color(0xe2e6ff, 0.85))
ctx.restoreGState()

// Highlight on the glass.
let shine = CGGradient(colorsSpace: space, colors: [color(0xffffff, 0.55), color(0xffffff, 0)] as CFArray, locations: [0, 1])!
ctx.drawRadialGradient(shine, startCenter: CGPoint(x: center.x - 110, y: center.y + 150), startRadius: 0,
                       endCenter: CGPoint(x: center.x - 110, y: center.y + 150), endRadius: 120, options: [])
ctx.restoreGState()

NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
print("wrote \(out)")
