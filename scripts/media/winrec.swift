// winrec <windowId> <seconds> <out.mov>: record one window at 30 fps with
// ScreenCaptureKit, even while it's covered. No cursor, no other windows.
// Build: swiftc -O scripts/media/winrec.swift -o target/perf/winrec
// Window id by pid: target/perf/winid (scripts/perf/winid.swift).
import AVFoundation
import AppKit
import ScreenCaptureKit

_ = NSApplication.shared  // CoreGraphics must be initialised before SCK.

let args = CommandLine.arguments
let wid = CGWindowID(args[1])!
let secs = Double(args[2])!
let out = URL(fileURLWithPath: args[3])
try? FileManager.default.removeItem(at: out)

final class Rec: NSObject, SCStreamOutput {
    let writer: AVAssetWriter
    let input: AVAssetWriterInput
    var started = false
    init(w: Int, h: Int) throws {
        writer = try AVAssetWriter(outputURL: out, fileType: .mov)
        input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: w, AVVideoHeightKey: h,
        ])
        input.expectsMediaDataInRealTime = true
        writer.add(input)
    }
    func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, sb.isValid,
              let att = (CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]])?.first,
              let raw = att[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete else { return }
        if !started {
            writer.startWriting(); writer.startSession(atSourceTime: sb.presentationTimeStamp); started = true
        }
        if input.isReadyForMoreMediaData { input.append(sb) }
    }
}

let sem = DispatchSemaphore(value: 0)
Task {
    do {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
        guard let win = content.windows.first(where: { $0.windowID == wid }) else { print("no window"); exit(1) }
        let cfg = SCStreamConfiguration()
        let w = Int(win.frame.width) * 2, h = Int(win.frame.height) * 2
        cfg.width = w; cfg.height = h
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: 30)
        cfg.showsCursor = false
        let rec = try Rec(w: w, h: h)
        let stream = SCStream(filter: SCContentFilter(desktopIndependentWindow: win), configuration: cfg, delegate: nil)
        try stream.addStreamOutput(rec, type: .screen, sampleHandlerQueue: .main)
        try await stream.startCapture()
        try await Task.sleep(nanoseconds: UInt64(secs * 1e9))
        try await stream.stopCapture()
        rec.input.markAsFinished()
        await rec.writer.finishWriting()
        print(out.path)
    } catch { print("error: \(error)"); exit(1) }
    sem.signal()
}
while sem.wait(timeout: .now()) == .timedOut { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
