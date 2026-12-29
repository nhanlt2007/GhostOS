// Render the successful, private-path-free transcript from repair-demo.py.
// swift scripts/render-demo.swift /path/to/transcript.txt docs/repair.gif
import Foundation
import CoreGraphics
import CoreText
import ImageIO
import UniformTypeIdentifiers

let args = CommandLine.arguments
guard args.count == 3 else { fatalError("Expected transcript and output GIF paths") }
let transcript = try String(contentsOfFile: args[1], encoding: .utf8)
let steps = ["Reproduce", "Repair", "Verify", "Rewind"]
var blocks = [[String]]()
for line in transcript.split(separator: "\n").map(String.init) {
    if line.hasPrefix("## ") {
        precondition(blocks.count < steps.count && line == "## " + steps[blocks.count])
        blocks.append([])
    } else {
        precondition(!blocks.isEmpty && line.utf8.count < 90)
        precondition(line.utf8.allSatisfy { (32...126).contains($0) })
        precondition(!line.contains("/Users/") && !line.contains("/private/"))
        blocks[blocks.count-1].append(line)
    }
}
precondition(blocks.count == 4 && blocks.allSatisfy { (1...9).contains($0.count) })
for (index, marker) in ["error[E0583]", "::Guarded", "0 failed", "SHA-256 verified"].enumerated() {
    precondition(blocks[index].contains { $0.contains(marker) }, "Incomplete demo")
}
precondition(blocks[3].last == "PASS  original E0583 reproduced after rewind")
let width = 1152, height = 620
let space = CGColorSpaceCreateDeviceRGB()
func color(_ rgb: Int, _ alpha: Double = 1.0) -> CGColor {
    CGColor(red: Double((rgb >> 16) & 255)/255, green: Double((rgb >> 8) & 255)/255,
            blue: Double(rgb & 255)/255, alpha: alpha)
}
let white = 0xF4F7FE, faded = 0xA3B3C9, mint = 0x6DF4CA, ink = 0x0B121D
let tints = [0xFFAA89, 0xAFACFF, mint, 0x77CCFF]
let titles = ["One missing Rust module", "Qwen writes the missing code",
              "Run the full workspace tests", "Rewind to the original tree"]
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
    box(0,0,1152,h,0,0x101A2A)
    let grad = CGGradient(colorsSpace:space,colors:[color(0x233B4B),color(0x101A2A)] as CFArray,locations:nil)!
    c.drawRadialGradient(grad,startCenter:CGPoint(x:80,y:h),startRadius:0,
                         endCenter:CGPoint(x:80,y:h),endRadius:670,options:[])
    // Original ghost mark
    box(49,32,34,36,17,mint)
    box(49,49,34,13,0,mint)
    for x in [49,61,73] { box(CGFloat(x),55,10,14,5,mint) }
    box(57,45,5,8,2.5,ink)
    box(70,45,5,8,2.5,ink)
    text("GhostOS",96,61,29,white,sans)
    text("v0.4.0",235,60,18,faded)
    box(812,33,291,36,18,0x1B2D40)
    box(830,47,9,9,5,mint)
    text("OLLAMA   /   qwen2.5:7b",853,57,17,0xCADEF0,bold)
    text(titles[stage],48,132,42,white,sans)
    text("0\(stage+1) / 04",1000,130,21,tint,bold)
    box(46,165,1060,354,18,0x364458)
    box(47,166,1058,352,17,ink)
    for (i,co) in [0xF48C88,0xF1C571,0x70D9BC].enumerated() {
        box(72+CGFloat(i)*22,186,12,12,6,co)
    }
    text("ghostos  /  temporary Git repository",157,198,17,faded)
    box(48,215,1056,1,0,0x253246)
    let lines = blocks[stage]
    let dy = min(44.0, 265.0 / Double(lines.count))
    let fontSize = min(24, 996.0/(Double(lines.map{$0.count}.max() ?? 1)*0.607))
    for (k,line) in lines.prefix(amount).enumerated() {
        let y = 251.0 + Double(k) * dy
        let col = line.hasPrefix("PASS") ? mint :
          line.hasPrefix("error") ? tints[0] :
          line.hasPrefix("??") ? 0xF2C577 :
          line.hasPrefix("+ ") ? 0xC7C3FF :
          line.contains("SHA-256 verified") ? tints[3] :
          line.hasPrefix("$ ") ? white : 0xC1D0E3
        if line.hasPrefix("$ ") || line.hasPrefix("+ ") {
            text(String(line.prefix(1)),74,y,fontSize,tint,bold)
            text(String(line.dropFirst(2)),106,y,fontSize,col)
        } else {
            text(line,74,y,fontSize,col,line.hasPrefix("PASS") ? bold : mono)
        }
    }
    for (i,label) in steps.enumerated() {
        let x = CGFloat(48+i*268)
        let co = i==stage ? tint : (i<stage ? mint : faded)
        box(x,550,250,4,2,i == stage ? tint : (i<stage ? 0x417E7B : 0x314359))
        text("0\(i+1)",x,589,18,co,bold)
        text(label,x+38,589,22,i==stage ? white : faded,sans)
    }
    return c.makeImage()!
}

var timeline = [(Int, Int, Double)]()
for (i,lines) in blocks.enumerated() {
    for k in 1...lines.count {
        if i == 0 && k < 3 { continue }
        let duration = k == lines.count ? [2.25, 2.55, 2.4, 3.4][i] :
                       (lines[k-1].hasPrefix("$") ? 0.68 : (i==1 ? 0.19 : 0.40))
        timeline.append((i,k,duration))
    }
}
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
