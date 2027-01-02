// Render verified terminal cells from scripts/record-tui.py.
// swift scripts/render-tui.swift frames.json assets/demo_preview.gif
import Foundation
import CoreGraphics
import CoreText
import ImageIO
import UniformTypeIdentifiers

let args = CommandLine.arguments
guard args.count == 3 else { fatalError("Expected JSON cells and output GIF paths") }
struct Screen: Decodable { let label:String; let cells:[[[String]]] }
let screens=try JSONDecoder().decode([Screen].self,from:Data(contentsOf:URL(fileURLWithPath:args[1])))
let width=1464, height=744
let space = CGColorSpaceCreateDeviceRGB()
func color(_ rgb: Int, _ alpha: Double = 1.0) -> CGColor {
    CGColor(red: Double((rgb >> 16) & 255)/255, green: Double((rgb >> 8) & 255)/255,
            blue: Double(rgb & 255)/255, alpha: alpha)
}
let white = 0xF4F7FE, faded = 0xA3B3C9, mint = 0x6DF4CA, ink = 0x0B121D
let tints = [mint,0xff787c,mint]
let sans = "HelveticaNeue-Bold", mono = "Menlo", bold = "Menlo-Bold"
func frame(_ stage: Int, _ amount: Int) -> CGImage {
    let h = CGFloat(height), tint = tints[stage]
    guard let c = CGContext(data:nil, width:width, height:height, bitsPerComponent:8, bytesPerRow:0,
                            space:space, bitmapInfo:CGImageAlphaInfo.premultipliedLast.rawValue) else {
        fatalError("Cannot allocate canvas")
    }
    func box(_ x:CGFloat,_ y:CGFloat,_ w:CGFloat,_ height:CGFloat,_ r:CGFloat,_ rgb:Int) {
        let rect = CGRect(x:x, y:h-y-height, width:w, height:height)
        c.setFillColor(color(rgb))
        c.addPath(CGPath(roundedRect:rect,cornerWidth:r,cornerHeight:r,transform:nil))
        c.fillPath()
    }
    @discardableResult func text(_ value:String,_ x:CGFloat,_ y:CGFloat,_ size:CGFloat,
                                _ rgb:Int,_ name:String=mono) -> CGFloat {
        let font = CTFontCreateWithName(name as CFString,size,nil)
        let attrs: [NSAttributedString.Key:Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String):font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String):color(rgb)]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string:value,attributes:attrs))
        c.textPosition = CGPoint(x:x,y:h-y)
        CTLineDraw(line,c)
        return CGFloat(CTLineGetTypographicBounds(line,nil,nil,nil))
    }

    box(0,0,1464,h,0,0x09101c)
    for i in 0..<3 {
        box(CGFloat(36+i*466),24,448,5,2,i==stage ? tint:0x223850)
    }
    text("0"+String(stage+1)+" / 03",36,85,26,tint,bold)
    text(screens[stage].label,210,86,36,white,sans)
    text("ghost ui",1260,85,24,faded,bold)
    for (row,line) in screens[stage].cells.enumerated() {
        for (col,cell) in line.enumerated() where cell[0] != " " {
            text(cell[0], CGFloat(36+col*12),CGFloat(144+row*24),20,Int(cell[1],radix:16)!,mono)
        }
    }
    return c.makeImage()!
}
let timeline = [(0,0,2.5),(1,0,3.2),(2,0,3.6)]
let url = URL(fileURLWithPath:args[2])
guard let dest = CGImageDestinationCreateWithURL(url as CFURL,UTType.gif.identifier as CFString,timeline.count,nil)
else { fatalError("Cannot create GIF") }
CGImageDestinationSetProperties(dest,[kCGImagePropertyGIFDictionary:[
    kCGImagePropertyGIFLoopCount:0]] as CFDictionary)
for (stage,amount,delay) in timeline {
    autoreleasepool {
        let image = frame(stage,amount)
        CGImageDestinationAddImage(dest,image,[kCGImagePropertyGIFDictionary:[
            kCGImagePropertyGIFDelayTime:delay]] as CFDictionary)
    }
}
precondition(CGImageDestinationFinalize(dest))
let result = CGImageSourceCreateWithURL(url as CFURL,nil)!
precondition(CGImageSourceGetCount(result) == timeline.count)
for i in timeline.indices {
    let decoded = CGImageSourceCreateImageAtIndex(result,i,nil)
    precondition(decoded?.width == width && decoded?.height == height)
}
print("Verified \(timeline.count) frames at \(width)x\(height)")
