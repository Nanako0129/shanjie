import CShanjie

/// One output of the core, copied into Swift values in the call that received it; the C output is
/// freed before this is returned (docs/spec/macos-shell.md §4).
///
/// R2: this holds user input. It is deliberately not an `Error` and not `CustomStringConvertible`
/// or `CustomDebugStringConvertible`, so it cannot reach a crash report or a log by description.
struct CoreOutput {
    var handled: Bool
    var commit: String
    var preedit: String
    var cursorUTF16: Int
    var candidates: [String]
    var selected: Int
    /// docs/spec/keys-and-composition.md §4.3: 0 = collapsed single row, > 0 = expanded grid with this many columns.
    var columns: Int
    /// Position of `candidates[0]` in the whole list, and the whole list's length (scroll bar).
    var first: Int
    var total: Int
    /// docs/spec/macos-shell.md §8.6.2: 0 horizontal (or no candidates), 1 vertical candidate window, 2 vertical
    /// prediction row (entered or not).
    var vertical: Int
    /// docs/spec/english-mixed.md §4.6: the open English run in `preedit`, UTF-16 start and length; both 0 when no run is open.
    var englishRunStart: Int = 0
    var englishRunLength: Int = 0
}

/// The result of a core call: an output, or the non-zero C ABI return code (carries no input).
enum CoreResult {
    case ok(CoreOutput)
    case failed(Int32)
}

/// An engine a background build made, on its way to the main thread (docs/spec/macos-shell.md §2.1, docs/spec/c-abi.md §5.2: an engine may be
/// created on another thread and then handed to the one that uses it). Nothing calls the handle while it is in here. It frees the handle exactly once: when
/// `CoreEngine.adopt` takes it, the engine's own deinit does; when the builder disposes of it, `release` on the builder's queue does; when the box is dropped
/// first (a stale result, a `Shell` that is gone), this deinit does.
/// `@unchecked Sendable` rests on that one hand-over: the box is filled on the build's thread, then only read on the main thread (or, once disposed, only
/// on the builder's queue), never on two threads at once.
public final class BuiltEngine: @unchecked Sendable {
    fileprivate var handle: OpaquePointer?
    fileprivate let free: @Sendable (OpaquePointer) -> Void

    init(_ handle: OpaquePointer, free: @escaping @Sendable (OpaquePointer) -> Void) {
        self.handle = handle
        self.free = free
    }

    /// Frees the handle now, on the calling thread (once; later calls and the deinit do nothing). `PackBuilder.dispose` calls it on its queue, so the free
    /// does not depend on which thread drops the last reference to the box.
    func release() {
        guard let h = handle else { return }
        handle = nil
        free(h)
    }

    deinit { release() }
}

/// The parts an engine shares with the engine the next pack switch builds (`shanjie_engine_share`, docs/spec/c-abi.md §5.4): data only, no
/// user input, no borrow of the engine. Owned by one background build, which calls `release` after its last `shanjie_engine_new_shared`
/// (so the handle is freed exactly once, after the calls that use it); the deinit is the net for a build that was dropped unrun.
final class SharedParts: @unchecked Sendable {
    private var handle: OpaquePointer?
    private let free: @Sendable (OpaquePointer) -> Void

    fileprivate init(_ handle: OpaquePointer, free: @escaping @Sendable (OpaquePointer) -> Void) {
        self.handle = handle
        self.free = free
    }

    var pointer: OpaquePointer? { handle }

    func release() {
        guard let h = handle else { return }
        handle = nil
        free(h)
    }

    deinit { release() }
}

/// Owns one `ShanjieEngine` handle. Every call is on the main thread (IMK's callback thread), as
/// the handle is not thread-safe (docs/spec/c-abi.md §5.2): an engine made on a background thread is handed over whole (`BuiltEngine`)
/// and only the main thread calls it afterwards.
@MainActor
final class CoreEngine {
    /// fileprivate, not private: only `RerankJob.apply(on:)` and `PredJob.apply(on:)` in this file read it.
    fileprivate let handle: OpaquePointer
    private let free: @Sendable (OpaquePointer) -> Void

    private init(handle: OpaquePointer, free: @escaping @Sendable (OpaquePointer) -> Void) {
        self.handle = handle
        self.free = free
    }

    /// The bits of the packs mask (`SHANJIE_PACK_*` in shanjie.h).
    static let packACG = UInt32(SHANJIE_PACK_ACG)
    static let packQuotes = UInt32(SHANJIE_PACK_QUOTES)
    static let packIT = UInt32(SHANJIE_PACK_IT)
    static let packMeme = UInt32(SHANJIE_PACK_MEME)
    static let packBeauty = UInt32(SHANJIE_PACK_BEAUTY)

    /// The 27-bit half-width punctuation mask constants (`SHANJIE_HALF_PUNCT_*` in shanjie.h).
    static let halfPunctDefaultMask: UInt32 = UInt32(SHANJIE_HALF_PUNCT_DEFAULT_MASK)
    static let halfPunctAllMask: UInt32 = UInt32(SHANJIE_HALF_PUNCT_ALL_MASK)

    /// `shanjie_engine_new`; on failure returns the code and nothing is allocated.
    /// `packsDir` is the directory of the word pack files and `packs` the bit mask of the packs to turn on (docs/spec/lexicon-and-packs.md §4.1, §4.2;
    /// the default is the ACG pack alone); a nil `packsDir` is `shanjie_engine_new`,
    /// so the engine is the one the app had before the packs existed.
    static func make(dataDir: String, layout: UInt32, packsDir: String? = nil, packs: UInt32 = packACG) -> (CoreEngine?, Int32) {
        var out: OpaquePointer?
        let code: Int32
        if let packsDir {
            code = shanjie_engine_new_packs(dataDir, layout, packsDir, packs, &out)
        } else {
            code = shanjie_engine_new(dataDir, layout, &out)
        }
        guard code == 0, let out else { return (nil, code == 0 ? 4 : code) }
        return (CoreEngine(handle: out, free: { shanjie_engine_free($0) }), 0)
    }

    /// Takes the engine a background build made (`nil` when it made none or the box was taken before). From here the main thread owns it.
    static func adopt(_ built: BuiltEngine?) -> CoreEngine? {
        guard let built, let h = built.handle else { return nil }
        built.handle = nil
        return CoreEngine(handle: h, free: built.free)
    }

    /// `shanjie_engine_share` (docs/spec/c-abi.md §5.4), on the main thread, where the engine lives: only copies references, reads no file.
    /// `(nil, code)` when the engine has no n-gram model (3) or on any other non-zero code.
    func share(free: @escaping @Sendable (OpaquePointer) -> Void) -> (SharedParts?, Int32) {
        var out: OpaquePointer?
        let code = shanjie_engine_share(handle, &out)
        guard code == 0, let out else { return (nil, code == 0 ? 4 : code) }
        return (SharedParts(out, free: free), 0)
    }

    isolated deinit { free(handle) }

    func loadLM(path: String) -> Int32 { shanjie_engine_load_lm(handle, path) }

    /// S7c-2a: the small model for the loaded n-gram model; call it after `loadLM`. Non-zero keeps the n-gram only.
    func loadTinyLM(path: String) -> Int32 { shanjie_engine_load_tinylm(handle, path) }

    /// docs/spec/semantic-rerank.md §4: the colloquial table (常談). Independent of the n-gram and the small model; the core applies it per job
    /// only in the chat profile, at any rerank strength, with the paired small model. Non-zero leaves the rerank as it was.
    func loadColloquial(path: String) -> Int32 { shanjie_engine_load_colloquial(handle, path) }

    /// S7c-2a: whether rerank jobs are made (the core's default is off since S7c-2c; the shell sends its own value to every engine); returns the snapshot, like `setDemote`.
    func setRerank(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_rerank(handle, on ? 1 : 0, &out), out)
    }

    /// Rerank strength (docs/spec/semantic-rerank.md §7): 0 conservative, 1 standard, 2 aggressive; returns the
    /// snapshot, like `setRerank`. The core remembers it without a small model and keeps it across `loadLM` / `loadTinyLM`.
    func setRerankLevel(_ level: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_rerank_level(handle, level, &out), out)
    }

    /// The levels the loaded small model offers (bit0 conservative, bit1 standard, bit2 aggressive); 0 without one, and on a
    /// non-zero code (logged; then nothing is offered).
    func rerankLevels() -> UInt32 {
        var mask: UInt32 = 0
        let code = shanjie_engine_rerank_levels(handle, &mask)
        if code != 0 { Log.shell.error("shanjie_engine_rerank_levels failed, code \(code)") }
        return code == 0 ? mask : 0
    }

    /// S7c-2a: the job of the last change, once; `(nil, 0)` when there is none, `(nil, code)` on a non-zero code (the header
    /// guarantees `*job` is NULL then, so there is nothing to free). The job is wrapped at once, so the pointer never leaves this
    /// file and is freed exactly once, by `free`, when the wrapper goes.
    func rerankTake(free: @escaping @Sendable (OpaquePointer) -> Void) -> (RerankJob?, Int32) {
        var job: OpaquePointer?
        let code = shanjie_engine_rerank_take(handle, &job)
        guard code == 0 else { return (nil, code) }
        return (job.map { RerankJob($0, free: free) }, 0)
    }

    /// docs/spec/prediction.md §12.2: whether `key`, `pick` and the rerank apply leave the prediction row to a job (the core's default is off, which computes it inside
    /// the call). Sent to every engine `Shell.setUp` makes, with the value of the preference read when the engine was built. The C code.
    func setPredAsync(_ on: Bool) -> Int32 { shanjie_engine_set_pred_async(handle, on ? 1 : 0) }

    /// docs/spec/prediction.md §12.3: whether the prediction row is owed (planned, not applied, caught up or cleared). `nil` on a non-zero code (logged; then
    /// nothing is owed as far as the shell knows).
    func predPending() -> Bool? {
        var pending: UInt32 = 0
        let code = shanjie_engine_pred_pending(handle, &pending)
        if code != 0 { Log.shell.error("shanjie_engine_pred_pending failed, code \(code)") }
        return code == 0 ? pending != 0 : nil
    }

    /// docs/spec/prediction.md §12.4: how many times the core computed an owed row itself since it was made (the timing log records it). `nil` on a non-zero code.
    func predCatchUps() -> UInt64? {
        var count: UInt64 = 0
        return shanjie_engine_pred_catch_ups(handle, &count) == 0 ? count : nil
    }

    /// docs/spec/prediction.md §12.2: the job of the last plan, once; `(nil, 0)` when there is none, `(nil, code)` on a non-zero code (`*job` is NULL then). The job is
    /// wrapped at once, like `rerankTake`.
    func predTake(free: @escaping @Sendable (OpaquePointer) -> Void) -> (PredJob?, Int32) {
        var job: OpaquePointer?
        let code = shanjie_engine_pred_take(handle, &job)
        guard code == 0 else { return (nil, code) }
        return (job.map { PredJob($0, free: free) }, 0)
    }

    /// s3e: replace the punctuation alternatives; 0 on success, 2 on an invalid table (kept as before).
    func setPunctuation(_ table: String) -> Int32 { shanjie_engine_set_punctuation(handle, table) }

    // S4 (docs/spec/learning.md §2, §10); each returns the C ABI code.

    /// `nil` means no left context (NULL).
    func setLeftContext(_ text: String?) -> Int32 {
        guard let text else { return shanjie_engine_set_left_context(handle, nil) }
        return text.withCString { shanjie_engine_set_left_context(handle, $0) }
    }

    /// sw: whether the demotion table applies (the core's default is on); recomputes the composition and
    /// returns the snapshot, like `setProfile`.
    func setDemote(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_demote(handle, on ? 1 : 0, &out), out)
    }

    /// V3: whether the prediction row is computed (the core's default is on); returns the snapshot, like `setDemote`.
    func setPrediction(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_prediction(handle, on ? 1 : 0, &out), out)
    }

    /// docs/spec/macos-shell.md §8.6.2: the orientation of the candidate windows that open from now on (the core's
    /// default is horizontal); an open window keeps its own, while a prediction row on screen is re-rendered in the new
    /// orientation in the snapshot (docs/spec/macos-shell.md §8.6.4). Sent to every engine `Shell.build()` makes, like `setPrediction`.
    func setCandidateVertical(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_candidate_vertical(handle, on ? 1 : 0, &out), out)
    }

    /// docs/spec/prediction.md §6: whether a symbol whose column is at or before the last filled column of the unit opens a new
    /// unfinished unit (the core's default is off); returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setAbbreviation(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_abbreviation(handle, on ? 1 : 0, &out), out)
    }

    /// zhen-mixed: the English mixing switch (the core's default is off): keys that cannot be a Zhuyin syllable revert
    /// directly to the raw keys as an English run in the composition. It takes effect only with the standard layout and 可省略韻母 off;
    /// returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setEnglish(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_english(handle, on ? 1 : 0, &out), out)
    }

    /// The defined bits of `shanjie_engine_set_fuzzy` (`FUZZY_ALL` in shanjie.h): bits 0-5. The core refuses a flag outside this mask.
    static let fuzzyAllMask: UInt32 = 0b11_1111
    /// The one-symbol typo bit (`FUZZY_ONE_SYM`): works in both layouts.
    static let fuzzyOneSymBit = 5

    /// fuzzy-input (docs/spec/decoder.md §6.2): bits 0-3 the four sound pairs (ㄣ/ㄥ, ㄓ/ㄗ, ㄔ/ㄘ, ㄕ/ㄙ), bit 4 the
    /// adjacent-key slips, bit 5 the one-symbol typos (the core's default is 0, which changes nothing; bit 4 does nothing in the
    /// Eten layout, bit 5 works in both); returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setFuzzy(_ flags: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_fuzzy(handle, flags, &out), out)
    }

    /// Third-tone sandhi (docs/spec/decoder.md §6.6; the core's default is on); returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setTone3(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_tone3(handle, on ? 1 : 0, &out), out)
    }

    /// zhen-revert: whether a key typed over the symbol already in its column reverts the unfinished syllable to the raw keys as
    /// English (the core's default is true); returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setEnglishOverwrite(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_english_overwrite(handle, on ? 1 : 0, &out), out)
    }

    /// zhen-keyorder with zhen-revert: whether keys out of Zhuyin's column order, and a tone key that makes a syllable the lexicon lacks,
    /// revert to the raw keys as English (the core's default is true); returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setEnglishKeyOrder(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_english_key_order(handle, on ? 1 : 0, &out), out)
    }

    /// zhen-reapply: whether a Zhuyin key in a column before a filled one is never English (trigger (b) off; the core's default is true);
    /// returns the snapshot. Sent to every engine `Shell.build()` makes.
    func setEnglishReversalGuard(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_english_reversal_guard(handle, on ? 1 : 0, &out), out)
    }

    /// shift-toggle: the ASCII state of the app the shell is serving (the core's default is off). In it a printable character key goes on the
    /// English run as typed; returns the snapshot (the unfinished syllable has become the run). Sent on activate, owner change and toggle.
    func setAscii(_ on: Bool) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_ascii(handle, on ? 1 : 0, &out), out)
    }

    func setLearning(_ enabled: Bool) -> Int32 { shanjie_engine_set_learning(handle, enabled ? 1 : 0) }

    func learningOpen(dir: String) -> Int32 { shanjie_engine_learning_open(handle, dir) }

    func learningClear() -> Int32 { shanjie_engine_learning_clear(handle) }

    /// bit0: a full rewrite of the learning file failed and no full rewrite or clear has succeeded
    /// since (docs/spec/learning.md §10; a failed append that falls back to a successful rewrite does not set it).
    /// `nil` on a non-zero code.
    func learningStatus() -> UInt32? {
        var flags: UInt32 = 0
        return shanjie_engine_learning_status(handle, &flags) == 0 ? flags : nil
    }

    func key(_ key: ShanjieKey) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_key(handle, key, &out), out)
    }

    /// docs/spec/keys-and-composition.md §4.3 mouse pick: `index` is a position in the last output's candidates. With the
    /// candidate window closed and a prediction row showing (entered or not), it selects that row's item
    /// (docs/spec/prediction.md §1.1). Code 2 when neither is showing or `index` is outside that output (state unchanged).
    /// docs/spec/keys-and-composition.md §8.1: the punctuation layout, 0 Apple Zhuyin's (the core's default) or 1 McBopomofo's. Sent to every engine
    /// `Shell.build()` makes, like `setCandidateVertical`.
    func setPunctLayout(_ layout: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_punct_layout(handle, layout, &out), out)
    }

    /// docs/spec/keys-and-composition.md §8.1: the 27-bit half-width punctuation mask (bits 0..26; 0 = all off, the core's default).
    /// Sent to every engine `Shell.build()` makes and on every change.
    func setHalfPunct(_ mask: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_half_punct(handle, mask, &out), out)
    }

    func pick(_ index: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_pick(handle, index, &out), out)
    }

    /// mode 0 commits the composition then clears, 1 discards, 2 drops the unfinished syllable and then commits.
    func reset(mode: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_reset(handle, mode, &out), out)
    }

    /// profile 0 chat, 1 formal.
    func setProfile(_ profile: UInt32) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return Self.take(shanjie_engine_set_profile(handle, profile, &out), out)
    }

    /// Copies every field into Swift values, then frees the C output at once.
    fileprivate static func take(_ code: Int32, _ out: UnsafeMutablePointer<ShanjieOutput>?) -> CoreResult {
        guard code == 0, let out else {
            shanjie_output_free(out)  // NULL on a non-zero code (docs/spec/c-abi.md §4.1, §5.1); freeing NULL is a no-op
            return .failed(code == 0 ? 4 : code)
        }
        defer { shanjie_output_free(out) }
        let o = out.pointee
        var candidates: [String] = []
        if let list = o.candidates {
            for i in 0..<Int(o.candidate_count) {
                if let c = list[i] { candidates.append(String(cString: c)) }
            }
        }
        return .ok(CoreOutput(
            handled: o.handled != 0,
            commit: String(cString: o.commit),
            preedit: String(cString: o.preedit),
            cursorUTF16: Int(o.cursor_utf16),
            candidates: candidates,
            selected: Int(o.candidate_selected),
            columns: Int(o.candidate_columns),
            first: Int(o.candidate_first),
            total: Int(o.candidate_total),
            vertical: Int(o.candidate_vertical),
            englishRunStart: Int(o.english_run_utf16_start),
            englishRunLength: Int(o.english_run_utf16_len)
        ))
    }
}

/// One rerank job of the core (S7c-2a; docs/spec/semantic-rerank.md §8.1). It holds candidate text and the left
/// context, so it is not `CustomStringConvertible` and is never logged (R2).
///
/// `@unchecked Sendable` rests on three invariants the shell keeps (the header's rules for one job):
/// 1. One run at a time: `run()` is called once, on one thread, by the shell's runner, which runs a single job at a time.
/// 2. `apply(on:)` only after `run()` returned, by either of two orderings: the runner hands the code back through
///    `DispatchQueue.main.async`, which orders the background run before the main-thread apply; or Enter's bounded wait
///    (docs/spec/keys-and-composition.md §7.3) is woken by a semaphore the queue signals only after `run()` returned, and the
///    shell applies on the waking thread. Either way the job is finished once: the later callback applies nothing.
/// 3. The job is freed only in `deinit`, exactly once: the last reference may go on any thread (the header allows free on
///    any thread once run returned), and the runner's closure holds this wrapper, never the pointer, while run is running.
public final class RerankJob: @unchecked Sendable {
    private let job: OpaquePointer
#if SHANJIE_TIMING
    /// The timing build's job number (docs/spec/semantic-rerank.md §8.6): set on the main thread when the job is taken, before the runner gets it.
    var timingSeq: UInt64 = 0
#endif
    private let free: @Sendable (OpaquePointer) -> Void

    fileprivate init(_ job: OpaquePointer, free: @escaping @Sendable (OpaquePointer) -> Void) {
        self.job = job
        self.free = free
    }

    deinit { free(job) }

    /// `shanjie_rerank_run`, off the main thread: 0, or 4 (caught panic; nothing touched, no result kept).
    nonisolated func run() -> Int32 { shanjie_rerank_run(job) }

    /// `shanjie_engine_rerank_apply` on the main thread: `.ok` with the snapshot when the composition changed, `.failed(5)`
    /// for no change (stale, nothing to do, applied before), `.failed(4)` internal (the engine has reset itself).
    @MainActor func apply(on engine: CoreEngine) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return CoreEngine.take(shanjie_engine_rerank_apply(engine.handle, job, &out), out)
    }
}

/// One job of the prediction row (docs/spec/prediction.md §12.2, docs/spec/c-abi.md §5.5), in the shape of `RerankJob` and under the same three invariants:
/// one run, on one thread, by the shell's runner; `apply(on:)` only after `run()` returned (the runner hands the code back through
/// `DispatchQueue.main.async`); freed only in `deinit`, exactly once. It holds the typed text (the keys of the composition), so it is not
/// `CustomStringConvertible` and is never logged (R2).
public final class PredJob: @unchecked Sendable {
    private let job: OpaquePointer
    private let free: @Sendable (OpaquePointer) -> Void

    fileprivate init(_ job: OpaquePointer, free: @escaping @Sendable (OpaquePointer) -> Void) {
        self.job = job
        self.free = free
    }

    deinit { free(job) }

    /// `shanjie_pred_run`, off the main thread: 0, or 4 (caught panic; nothing touched, no result kept).
    nonisolated func run() -> Int32 { shanjie_pred_run(job) }

    /// `shanjie_engine_pred_apply` on the main thread: `.ok` with the snapshot that carries the row, `.failed(5)` when the row is not owed for this job any more
    /// (a key or setting caught it up or cleared it, or it was applied), `.failed(4)` internal (the engine has reset itself).
    @MainActor func apply(on engine: CoreEngine) -> CoreResult {
        var out: UnsafeMutablePointer<ShanjieOutput>?
        return CoreEngine.take(shanjie_engine_pred_apply(engine.handle, job, &out), out)
    }
}
