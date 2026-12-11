// SPDX-License-Identifier: GPL-3.0-or-later
// Generates original synthetic H.264 fixtures with embedded AAC or PCM.
// Usage: generate_echo_h264_aac OUTPUT [aac|pcm|reordered]
// Encoder output may differ by host; decoded shape and signals are the
// reproducibility contract, not byte-for-byte identity. All content is generated arithmetically; no external or
// proprietary media is used.
import AVFoundation
import CoreVideo
import Foundation

guard (2...3).contains(CommandLine.arguments.count) else { fatalError("usage: generate_echo_h264_aac OUTPUT [aac|pcm|reordered]") }
let mode = CommandLine.arguments.count == 3 ? CommandLine.arguments[2] : "aac"
guard ["aac", "pcm", "reordered"].contains(mode) else { fatalError("unknown fixture mode") }
let isPCM = mode == "pcm"
let reordering = mode == "reordered"
let output = URL(fileURLWithPath: CommandLine.arguments[1])
if FileManager.default.fileExists(atPath: output.path) { try FileManager.default.removeItem(at: output) }
let writer = try AVAssetWriter(outputURL: output, fileType: isPCM ? .mov : .mp4)

// Video: six distinct 32x32 H.264 frames at 30 Hz by default. The
// reordered variant has twenty-four 128x128 frames with the same color cycle.
// Each frame is a uniform saturated color band pattern whose large regions
// survive H.264 quantization with bounded error.
let width = reordering ? 128 : 32
let height = reordering ? 128 : 32
let frameCount = reordering ? 24 : 6
let rate: Int32 = 30
let videoSettings: [String: Any] = [
    AVVideoCodecKey: AVVideoCodecType.h264,
    AVVideoWidthKey: width,
    AVVideoHeightKey: height,
    AVVideoCompressionPropertiesKey: [
        AVVideoAllowFrameReorderingKey: reordering,
        AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
        AVVideoExpectedSourceFrameRateKey: rate,
        AVVideoMaxKeyFrameIntervalKey: frameCount,
    ],
]
let videoInput = AVAssetWriterInput(mediaType: .video, outputSettings: videoSettings)
videoInput.expectsMediaDataInRealTime = false
let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: videoInput, sourcePixelBufferAttributes: [
    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
])

// Audio: 48 kHz, matching video duration. AAC is stereo (480/960 Hz);
// the PCM MOV variant is mono (480 Hz). Both have amplitude 8000.
let sampleRate = 48000
let channelCount = isPCM ? 1 : 2
let audioFrames = sampleRate * frameCount / Int(rate)
var audioSettings: [String: Any] = [
    AVFormatIDKey: isPCM ? kAudioFormatLinearPCM : kAudioFormatMPEG4AAC,
    AVSampleRateKey: sampleRate,
    AVNumberOfChannelsKey: channelCount,
]
if isPCM {
    audioSettings[AVLinearPCMBitDepthKey] = 16
    audioSettings[AVLinearPCMIsFloatKey] = false
    audioSettings[AVLinearPCMIsBigEndianKey] = false
    audioSettings[AVLinearPCMIsNonInterleaved] = false
}
let audioInput = AVAssetWriterInput(mediaType: .audio, outputSettings: audioSettings)
audioInput.expectsMediaDataInRealTime = false

guard writer.canAdd(videoInput), writer.canAdd(audioInput) else { fatalError("cannot add inputs") }
writer.add(videoInput)
writer.add(audioInput)
guard writer.startWriting() else { fatalError("cannot start writer") }
writer.startSession(atSourceTime: .zero)

func pixelBuffer(frame index: Int) throws -> CVPixelBuffer {
    var buffer: CVPixelBuffer?
    let status = CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA, nil, &buffer)
    guard status == kCVReturnSuccess, let buffer else { throw NSError(domain: "fixture", code: Int(status)) }
    guard CVPixelBufferLockBaseAddress(buffer, []) == kCVReturnSuccess else { fatalError("pixel buffer lock failed") }
    defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
    let bytesPerRow = CVPixelBufferGetBytesPerRow(buffer)
    let base = CVPixelBufferGetBaseAddress(buffer)!
    // Frame `index` is uniform color (blue=64+index*16, green=160-index*8,
    // red=96+index*8) in the left half and its complement in the right half,
    // two large constant regions per frame.
    let colorIndex = index % 6
    let blue = UInt8(64 + colorIndex * 16)
    let green = UInt8(160 - colorIndex * 8)
    let red = UInt8(96 + colorIndex * 8)
    for row in 0..<height {
        let line = base.advanced(by: row * bytesPerRow).assumingMemoryBound(to: UInt8.self)
        for column in 0..<width {
            let pixel = line.advanced(by: column * 4)
            if column < width / 2 {
                pixel[0] = blue
                pixel[1] = green
                pixel[2] = red
            } else {
                pixel[0] = 255 - blue
                pixel[1] = 255 - green
                pixel[2] = 255 - red
            }
            pixel[3] = 255
        }
    }
    return buffer
}

// Audio samples: interleaved signed 16-bit PCM, sine waves.
var pcm = [Int16](repeating: 0, count: audioFrames * channelCount)
for frame in 0..<audioFrames {
    let t = Double(frame) / Double(sampleRate)
    let left = Int16((sin(2.0 * .pi * 480.0 * t) * 8000.0).rounded())
    let right = Int16((sin(2.0 * .pi * 960.0 * t) * 8000.0).rounded())
    pcm[frame * channelCount] = left
    if channelCount == 2 { pcm[frame * channelCount + 1] = right }
}
let bytesPerFrame = channelCount * 2
func appendAudio(offset: Int) -> Int {
    let frames = min(1024, audioFrames - offset)
    let byteCount = frames * bytesPerFrame
    var block: CMBlockBuffer?
    let status = CMBlockBufferCreateWithMemoryBlock(
        allocator: kCFAllocatorDefault,
        memoryBlock: nil,
        blockLength: byteCount,
        blockAllocator: kCFAllocatorDefault,
        customBlockSource: nil,
        offsetToData: 0,
        dataLength: byteCount,
        flags: 0,
        blockBufferOut: &block
    )
    guard status == kCMBlockBufferNoErr, let block else { fatalError("block creation failed") }
    let copyStatus = pcm.withUnsafeBytes { raw in
        let src = raw.baseAddress!.advanced(by: offset * bytesPerFrame)
        return CMBlockBufferReplaceDataBytes(with: src, blockBuffer: block, offsetIntoDestination: 0, dataLength: byteCount)
    }
    guard copyStatus == kCMBlockBufferNoErr else { fatalError("audio block copy failed") }
    var timing = CMSampleTimingInfo(
        duration: CMTime(value: 1, timescale: CMTimeScale(sampleRate)),
        presentationTimeStamp: CMTime(value: CMTimeValue(offset), timescale: CMTimeScale(sampleRate)),
        decodeTimeStamp: .invalid
    )
    var format: CMAudioFormatDescription?
    var asbd = AudioStreamBasicDescription(
        mSampleRate: Float64(sampleRate),
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
        mBytesPerPacket: UInt32(bytesPerFrame),
        mFramesPerPacket: 1,
        mBytesPerFrame: UInt32(bytesPerFrame),
        mChannelsPerFrame: UInt32(channelCount),
        mBitsPerChannel: 16,
        mReserved: 0
    )
    let formatStatus = CMAudioFormatDescriptionCreate(allocator: kCFAllocatorDefault, asbd: &asbd, layoutSize: 0, layout: nil, magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &format)
    guard formatStatus == noErr, let format else { fatalError("format creation failed") }
    var sample: CMSampleBuffer?
    var sampleSize = bytesPerFrame
    let sampleStatus = CMSampleBufferCreateReady(allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format, sampleCount: CMItemCount(frames), sampleTimingEntryCount: 1, sampleTimingArray: &timing, sampleSizeEntryCount: 1, sampleSizeArray: &sampleSize, sampleBufferOut: &sample)
    guard sampleStatus == noErr, let sample else { fatalError("sample creation failed") }
    guard audioInput.append(sample) else { fatalError("audio append failed") }
    return frames
}

// Interleave inputs so the writer cannot stall while waiting for the other
// track. Bound the whole append phase using a monotonic clock.
let deadline = ProcessInfo.processInfo.systemUptime + 15
var videoIndex = 0
var audioOffset = 0
while videoIndex < frameCount || audioOffset < audioFrames {
    guard writer.status == .writing, ProcessInfo.processInfo.systemUptime < deadline else {
        writer.cancelWriting()
        fatalError("writer failed/timed out during append: \(String(describing: writer.error))")
    }
    var progressed = false
    if videoIndex < frameCount && videoInput.isReadyForMoreMediaData {
        let buffer = try pixelBuffer(frame: videoIndex)
        let time = CMTime(value: CMTimeValue(videoIndex), timescale: rate)
        guard adaptor.append(buffer, withPresentationTime: time) else { fatalError("video append failed") }
        videoIndex += 1
        if videoIndex == frameCount { videoInput.markAsFinished() }
        progressed = true
    }
    if audioOffset < audioFrames && audioInput.isReadyForMoreMediaData {
        audioOffset += appendAudio(offset: audioOffset)
        if audioOffset == audioFrames { audioInput.markAsFinished() }
        progressed = true
    }
    if !progressed { Thread.sleep(forTimeInterval: 0.001) }
}
writer.endSession(atSourceTime: CMTime(value: CMTimeValue(frameCount), timescale: rate))
let done = DispatchSemaphore(value: 0)
writer.finishWriting { done.signal() }
guard done.wait(timeout: .now() + 10) == .success else { writer.cancelWriting(); fatalError("writer finish timed out") }
guard writer.status == .completed else { fatalError("writer failed: \(String(describing: writer.error))") }
print(output.path)

// Verify the actual compressed output order, not just the encoder setting.
// AVAssetReaderTrackOutput with nil settings yields compressed decode-order
// buffers. The output PTS includes container edits, unlike raw media PTS.
// Reordered fixtures must contain at least one descending output PTS.
let asset = AVURLAsset(url: output)
let tracks = asset.tracks(withMediaType: .video)
guard tracks.count == 1 else { fatalError("expected one video track") }
let reader = try AVAssetReader(asset: asset)
let compressed = AVAssetReaderTrackOutput(track: tracks[0], outputSettings: nil)
guard reader.canAdd(compressed) else { fatalError("cannot add compressed track") }
reader.add(compressed)
guard reader.startReading() else { fatalError("cannot read compressed fixture") }
var order: [Int64] = []
while let sample = compressed.copyNextSampleBuffer() {
    if CMSampleBufferGetNumSamples(sample) == 0 { continue }
    guard order.count < frameCount else { fatalError("too many video samples") }
    let pts = CMSampleBufferGetOutputPresentationTimeStamp(sample)
    let grid = CMTimeConvertScale(pts, timescale: rate, method: .default)
    guard grid == pts else { fatalError("unexpected off-grid video PTS") }
    order.append(grid.value)
}
guard reader.status == .completed, order.sorted() == (0..<frameCount).map(Int64.init) else { fatalError("invalid compressed frame sequence: \(order)") }
let descending = zip(order, order.dropFirst()).contains { $0 > $1 }
guard descending == reordering else { fatalError("unexpected compressed presentation order: \(order)") }
print("compressed video frame PTS order: \(order)")
