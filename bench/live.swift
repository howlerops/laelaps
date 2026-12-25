// Writes AAC the way a recorder does: sound arrives a little at a time and the length isn't known.
import AVFoundation
let seconds = Int(CommandLine.arguments[1])!, dir = CommandLine.arguments[2]
let pcm = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!
let aac: [String: Any] = [AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 48000, AVNumberOfChannelsKey: 1, AVEncoderBitRateKey: 64000]
func buffer(_ at: Int) -> AVAudioPCMBuffer {
  let b = AVAudioPCMBuffer(pcmFormat: pcm, frameCapacity: 4800)!; b.frameLength = 4800
  for i in 0..<4800 { b.floatChannelData![0][i] = 0.3 * sin(Float((at * 4800 + i) % 48000) * 0.05) }
  return b
}
do {
  let f = try AVAudioFile(forWriting: URL(fileURLWithPath: "\(dir)/file-\(seconds).m4a"), settings: aac)
  for i in 0..<(seconds * 10) { try f.write(from: buffer(i)) }
}
let url = URL(fileURLWithPath: "\(dir)/writer-\(seconds).m4a")
let w = try AVAssetWriter(outputURL: url, fileType: .m4a)
let input = AVAssetWriterInput(mediaType: .audio, outputSettings: aac); input.expectsMediaDataInRealTime = true
w.add(input); w.startWriting(); w.startSession(atSourceTime: .zero)
for i in 0..<(seconds * 10) {
  let b = buffer(i); var s: CMSampleBuffer?
  var t = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 48000), presentationTimeStamp: CMTime(value: Int64(i * 4800), timescale: 48000), decodeTimeStamp: .invalid)
  CMSampleBufferCreate(allocator: nil, dataBuffer: nil, dataReady: false, makeDataReadyCallback: nil, refcon: nil, formatDescription: pcm.formatDescription, sampleCount: 4800, sampleTimingEntryCount: 1, sampleTimingArray: &t, sampleSizeEntryCount: 0, sampleSizeArray: nil, sampleBufferOut: &s)
  CMSampleBufferSetDataBufferFromAudioBufferList(s!, blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: 0, bufferList: b.audioBufferList)
  while !input.isReadyForMoreMediaData { usleep(1000) }
  input.append(s!)
}
input.markAsFinished(); let done = DispatchSemaphore(value: 0); w.finishWriting { done.signal() }; done.wait()
print("writer", w.status.rawValue, w.error as Any)
// The class an app records with. A runner has no microphone, so this may give nothing.
let r = try AVAudioRecorder(url: URL(fileURLWithPath: "\(dir)/recorder-\(seconds).m4a"), settings: aac)
print("recorder starts:", r.record()); if seconds <= 30 { sleep(UInt32(seconds)) }; r.stop()
