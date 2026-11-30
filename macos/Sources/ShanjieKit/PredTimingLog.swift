import Foundation

/// Where the prediction row's timing log is switched on and put (docs/spec/macos-shell.md §14.4). Diagnostic preferences, off in a shipped build; the app
/// reads them with `defaults`, they are not in the settings window. `predictionAsync` (the row computed in the background, default on when the key is absent) is
/// here too because it is the other diagnostic switch of the row: it is read when an engine is built, so a change waits for the next engine.
@MainActor
public protocol PredictionAsyncStore: AnyObject {
    var predictionAsync: Bool? { get set }
    /// `true` switches the timing log on (nothing else does; absent means off).
    var predictionTimingLog: Bool? { get set }
    /// The file the log is appended to while it is on; `nil` keeps it in memory only (the tests read it there).
    var predictionTimingLogFile: String? { get set }
}

/// The in-memory store. The default is `predictionAsync` off (a test rig that does not name it keeps the synchronous behaviour of every other test); the shell
/// reads `nil` as on, the app's `defaults` store is the one that can hold `nil`.
@MainActor
public final class MemoryPredictionAsyncStore: PredictionAsyncStore {
    public var predictionAsync: Bool?
    public var predictionTimingLog: Bool?
    public var predictionTimingLogFile: String?
    public init(_ predictionAsync: Bool? = false, timingLog: Bool? = nil, file: String? = nil) {
        self.predictionAsync = predictionAsync
        predictionTimingLog = timingLog
        predictionTimingLogFile = file
    }
}

/// docs/spec/macos-shell.md §14.4: the timing log of the prediction row, for the measurement of key to row (docs/contracts/pred-latency-2.md §2). Off unless
/// the diagnostic preference switches it on. Every field is a number or one of a closed set of words (`mode`, `drawn`, `hidden`, `timeout`, `flicker`): no typed
/// text, no candidate, no bundle ID. A key's sequence number counts the keys the shell sent to the core since the log was made.
///
/// Lines (tab separated, the clock is monotonic microseconds):
///   `mode <background|sync|off>`            at the start of every engine
///   `key <seq> <t>`                        a key reached the core
///   `marked <seq> <t>`                     the composition was drawn for the key (or for the job's output)
///   `row <seq> <t> <drawn|hidden>`         the prediction row of the key was drawn, or hidden
///   `delivered <seq> <0|1>`                written when the next key arrives: whether the key's own row was drawn before it
///   `timeout <seq> <t>`                    the 100 ms wait ended and the row was hidden (a later apply that draws the row again is not a flicker)
///   `flicker <seq> <t>`                    the row was hidden by an output that took no new job while the old job was still coming, and that job then drew it
///   `catchups <seq> <n>`                   the core's count of owed rows it computed itself, after the key was handled
@MainActor
public final class PredTimingLog {
    public private(set) var lines: [String] = []
    /// Read by the tests and by the VM acceptance (§14.5): the two events the contract's section 3 item 6 counts.
    public private(set) var timeoutHides = 0
    public private(set) var flickers = 0
    /// The sequence number of the last key (0: none yet).
    public private(set) var seq = 0
    public var enabled = false
    var file: String?
    var clock: () -> UInt64 = { clock_gettime_nsec_np(CLOCK_MONOTONIC) / 1000 }
    private var drawn: Set<Int> = []
    private var handle: FileHandle?

    public init() {}

    /// Re-reads the two preferences (every engine start).
    func configure(enabled: Bool, file: String?) {
        self.enabled = enabled
        if self.file != file {
            try? handle?.close()
            handle = nil
        }
        self.file = file
    }

    private func put(_ line: String) {
        lines.append(line)
        guard let file else { return }
        if handle == nil {
            if !FileManager.default.fileExists(atPath: file) { FileManager.default.createFile(atPath: file, contents: nil) }
            handle = FileHandle(forWritingAtPath: file)
            _ = try? handle?.seekToEnd()
        }
        try? handle?.write(contentsOf: Data((line + "\n").utf8))
    }

    func mode(_ m: String) {
        guard enabled else { return }
        put("mode\t\(m)")
    }

    /// A key reaches the core: the number of the key, and the answer for the one before.
    @discardableResult
    func key() -> Int {
        seq += 1
        guard enabled else { return seq }
        if seq > 1 { put("delivered\t\(seq - 1)\t\(drawn.contains(seq - 1) ? 1 : 0)") }
        drawn = drawn.filter { $0 >= seq - 1 }
        put("key\t\(seq)\t\(clock())")
        return seq
    }

    func marked(_ seq: Int) {
        guard enabled else { return }
        put("marked\t\(seq)\t\(clock())")
    }

    func row(_ seq: Int, drawn isDrawn: Bool) {
        guard enabled else { return }
        if isDrawn { drawn.insert(seq) }
        put("row\t\(seq)\t\(clock())\t\(isDrawn ? "drawn" : "hidden")")
    }

    /// The counts are kept even with the log off, so a test of the shell's rule needs no preference.
    func timeoutHide(_ seq: Int) {
        timeoutHides += 1
        guard enabled else { return }
        put("timeout\t\(seq)\t\(clock())")
    }

    func flicker(_ seq: Int) {
        flickers += 1
        guard enabled else { return }
        put("flicker\t\(seq)\t\(clock())")
    }

    func catchUps(_ seq: Int, _ n: UInt64) {
        guard enabled else { return }
        put("catchups\t\(seq)\t\(n)")
    }
}
