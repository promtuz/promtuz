import AppKit

// Finder can open slightly wider than the saved 640 × 384 window. Extend the
// dot grid beyond its 640 × 352 content area without shifting the drag targets.
let canvasWidth = 680
let canvasHeight = 380
let letters = [
    ["1111110", "1111111", "1100011", "1111111", "1111110", "1100000", "1100000", "1100000"],
    ["1111110", "1111111", "1100011", "1111111", "1111100", "1101110", "1100111", "1100011"],
    ["0111110", "1111111", "1100011", "1100011", "1100011", "1100011", "1111111", "0111110"],
    ["1100011", "1110111", "1111111", "1111111", "1101011", "1100011", "1100011", "1100011"],
    ["1111111", "1111111", "0011100", "0011100", "0011100", "0011100", "0011100", "0011100"],
    ["1100011", "1100011", "1100011", "1100011", "1100011", "1100011", "1111111", "0111110"],
    ["1111111", "1111111", "0000111", "0001110", "0011100", "0111000", "1111111", "1111111"],
]

func color(_ rgb: Int) -> NSColor {
    NSColor(srgbRed: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
            blue: CGFloat(rgb & 255) / 255, alpha: 1)
}

func paint() {
    let base = color(0x101721)
    base.setFill()
    NSRect(x: 0, y: 0, width: canvasWidth, height: canvasHeight).fill()
    let palette = [0x233045, 0x3887FB, 0x6FC5FF, 0x2957B1, 0xB4E5FF, 0x499FF7].map(color)
    var dots = Array(repeating: Array(repeating: 0, count: canvasWidth / 5), count: canvasHeight / 5)
    func stamp(_ x: Int, _ y: Int, _ rows: [String], scale: Int = 1, tone: Int = 1) {
        for (row, line) in rows.enumerated() {
            for (column, pixel) in line.enumerated() {
                guard let value = pixel.wholeNumberValue, value > 0 else { continue }
                for j in 0..<scale {
                    for i in 0..<scale {
                        dots[y + row * scale + j][x + column * scale + i] = tone * value
                    }
                }
            }
        }
    }
    for (index, letter) in letters.enumerated() {
        stamp(9 + index * 16, 8, letter, scale: 2, tone: 6)
    }
    stamp(7, 54, [
        "...11111...", "..1222221..", ".12.....21.", ".12.....21.", ".12.....21.",
        "22222222222", "21111111112", "21114441111", "11114441111", "11111411111",
        "11111411111", "11111111111", ".333333333.",
    ])
    stamp(108, 53, [
        "......2......", "....22122....", "..221111122..", "2211111111122", "2111111111112",
        "2111111114412", "2111111144112", "2114411441112", ".21144441112.", ".21114411112.",
        "..211111112..", "...2111112...", "....22122....", "......2......",
    ])
    stamp(23, 57, [
        ".55555555.", "5222222225", "5222222225", "5233333325", "5222222225",
        "5233332225", "5222222225", ".55555555.", "..55......", "..5.......",
    ])
    stamp(94, 57, [
        "......5555.", ".....522225", ".....52..25", ".....52..25", "....5522225",
        "...5555555.", "..555......", ".55555.....", "555.5......", "55.........",
    ])
    for (x,y) in [(3,8), (121,18), (19,55), (104,65), (32,2), (87,4), (1,48), (114,41)] {
        stamp(x, y, [".3.", "323", ".3."])
    }
    func dot(_ x: CGFloat, _ y: CGFloat, _ diameter: CGFloat, _ ink: NSColor) {
        ink.setFill()
        NSBezierPath(ovalIn: NSRect(x: x - diameter/2, y: y - diameter/2, width: diameter, height: diameter)).fill()
    }
    for (j, row) in dots.enumerated() {
        for (i, tone) in row.enumerated() {
            let x = CGFloat(i) * 5 + 2.5
            let y = CGFloat(j) * 5 + 3.5
            if tone == 6 {
                dot(x, y, 4.7, palette[1].withAlphaComponent(0.60 - 0.018 * CGFloat(j-8)))
            } else if tone > 0 {
                dot(x, y, 4.25, palette[tone])
            } else {
                dot(x, y, 1.5, palette[0])
            }
        }
    }

    // End all three ramps at the same tip, drawing the shared dot only once.
    for (count, slope) in [(16, 0), (4, -1), (4, 1)] {
        for i in (slope == 0 ? 0 : 1)...count {
            let progress = 1 - CGFloat(i) / CGFloat(count + 1)
            dot(402.5 - CGFloat(i * 10), 178.5 + CGFloat(slope * i * 10),
                2.4 + 5.5 * progress, palette[2].withAlphaComponent(0.5 + 0.5 * progress))
        }
    }

    // Finder uses black label text on image backgrounds even in dark mode.
    for center in [158, 482] {
        for (row, width) in [100, 110, 110, 110, 100].enumerated() {
            color(0xAFD5FF).setFill()
            NSRect(x: center - width/2, y: 235 + row*5, width: width, height: 5).fill()
            for side in [-1, 1] {
                let x = CGFloat(center + side * (width/2 + 3))
                dot(x, CGFloat(238 + row*5), 4, palette[5])
                dot(x + CGFloat(side*5), CGFloat(238 + row*5), 2, palette[3])
            }
        }
    }
    let hint = NSAttributedString(string: "Drag Promtuz to Applications", attributes: [
        .font: NSFont.systemFont(ofSize: 15, weight: .medium), .foregroundColor: color(0xD9E7FF)
    ])
    hint.draw(at: NSPoint(x: round((640 - hint.size().width)/2), y: 293))
}

for scale in [1, 2] {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: canvasWidth * scale, pixelsHigh: canvasHeight * scale,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
        bytesPerRow: 0, bitsPerPixel: 0)!
    let context = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.current = NSGraphicsContext(cgContext: context.cgContext, flipped: true)
    context.cgContext.translateBy(x: 0, y: CGFloat(canvasHeight * scale))
    context.cgContext.scaleBy(x: CGFloat(scale), y: -CGFloat(scale))
    paint()
    NSGraphicsContext.current = nil
    let name = scale == 1 ? "installer.png" : "installer@2x.png"
    try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]+"/"+name))
}
