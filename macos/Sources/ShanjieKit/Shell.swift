import AppKit
import CShanjie
import Synchronization
import os

/// R2 (docs/spec/macos-shell.md §6): messages are static strings and C ABI return codes only.
/// No other value is ever interpolated, `.public` is never used, and nothing else logs.
enum Log {
    static let subsystem = "com.nyanako.inputmethod.shanjie"
    static let shell = Logger(subsystem: subsystem, category: "shell")
}

/// The text client of one IMK controller (IMKTextInput in the app, a fake in the tests).
@MainActor
public protocol TextClient: AnyObject {
    var bundleIdentifier: String? { get }
    func insertText(_ text: String, replacementRange: NSRange)
    func setMarkedText(_ text: NSAttributedString, selectionRange: NSRange)
    // S4 left context (docs/spec/learning.md §2). NSTextInputClient documents
    // markedRange as {NSNotFound, 0} without marked text; real clients also report {insertion, 0}.
    func selectedRange() -> NSRange
    func markedRange() -> NSRange
    func attributedSubstring(from range: NSRange) -> NSAttributedString?
    /// docs/spec/macos-shell.md §8.3: the line rectangle of the composition (screen coordinates), `nil` if the
    /// client reports none.
    /// `cursor`: the composition cursor in UTF-16 units within the marked text.
    func lineRect(cursor: Int) -> NSRect?
    /// docs/spec/keys-and-composition.md §9.4: the insertion point's line rectangle when nothing is marked (`attributes(forCharacterIndex: 0,
    /// lineHeightRectangle:)` in the app), `nil` if the client reports none.
    func caretRect() -> NSRect?
    /// docs/spec/macos-shell.md §2.3, §8.1: the light or dark appearance of the view being typed into, `nil` if unknown.
    var appearance: NSAppearance? { get }
}

extension TextClient {
    /// A client that cannot tell shows no hint.
    public func caretRect() -> NSRect? { nil }
}

/// The 英/中 hint of the Shift toggle (docs/spec/keys-and-composition.md §9.4): its own small window, display only, never key.
@MainActor
public protocol ShiftHintPanel: AnyObject {
    /// Shows `text` above `lineRect` (screen coordinates), left edges aligned, for `SHIFT_HINT_SECONDS`, then fades it away.
    func show(_ text: String, lineRect: NSRect, appearance: NSAppearance?, glassTint: Double)
}

/// Where the 單按 Shift 切換中英 switch is kept (docs/spec/keys-and-composition.md §9.1): `nil` means never chosen, which is off
/// (docs/spec/english-mixed.md §10.1; it was on earlier).
@MainActor
public protocol ShiftToggleStore: AnyObject {
    var shiftToggle: Bool? { get set }
    /// The 用哪一側的 Shift choice (docs/spec/keys-and-composition.md §9.1): `both`, `right` or `left` (`ShiftTap.Side`); absent or unknown is `both`.
    var shiftSide: String? { get set }
}

/// The in-memory ShiftToggleStore.
@MainActor
public final class MemoryShiftToggleStore: ShiftToggleStore {
    public var shiftToggle: Bool?
    public var shiftSide: String?
    public init(_ shiftToggle: Bool? = nil, side: String? = nil) {
        self.shiftToggle = shiftToggle
        shiftSide = side
    }
}

/// The explanation window of the English defaults change (docs/spec/english-mixed.md §10.3): its own small
/// panel that never takes the typing app's keyboard focus but whose buttons can be clicked. The app target draws it.
@MainActor
public protocol EnglishNoticePanel: AnyObject {
    /// Whether the window is on screen.
    var isShown: Bool { get }
    /// Shows the window away from `caret` (screen coordinates, `nil` when unknown). `done(true)` is 打開設定, `done(false)` is 知道了
    /// or the close button; the window does not hide itself, the shell does.
    func show(caret: NSRect?, done: @escaping @MainActor (_ openSettings: Bool) -> Void)
    func hide()
}

/// Whether the explanation window is still owed (docs/spec/english-mixed.md §10.2, key `englishDefaultsNoticePending`): written by
/// the one-time reset in main.swift for a person who updated from an earlier version, cleared by a button or the close button.
@MainActor
public protocol EnglishNoticeStore: AnyObject {
    var pending: Bool { get set }
}

/// The in-memory EnglishNoticeStore.
@MainActor
public final class MemoryEnglishNoticeStore: EnglishNoticeStore {
    public var pending: Bool
    public init(_ pending: Bool = false) { self.pending = pending }
}

/// SHIFT_HINT_SECONDS (docs/spec/keys-and-composition.md §9.4): how long the 英/中 hint stays before it fades.
public let SHIFT_HINT_SECONDS: TimeInterval = 1.0

/// A display-only candidate list (an NSPanel in the app). It never receives keys.
@MainActor
public protocol CandidatePanel: AnyObject {
    /// `notes[i]`: the name shown beside `candidates[i]` (s3f), `nil` for none.
    /// `columns`: 0 for the collapsed single row, else the expanded grid's columns (docs/spec/macos-shell.md §8.1).
    /// `first`, `total`: the position of `candidates[0]` in the whole list and the list's length
    /// (the scroll indicator).
    /// `lineRect`: where the composition's line is (docs/spec/macos-shell.md §8.3), `nil` if unknown.
    /// `appearance`: the client's (docs/spec/macos-shell.md §2.3, §8.1), `nil` for the system's.
    /// `glassTint`: the 0...1 slider value (docs/spec/macos-shell.md §8.7), applied on every show, 0 included.
    /// `vertical`: the core's `candidate_vertical` of this output (docs/spec/macos-shell.md §8.6.2, §8.6.4): 0
    /// horizontal, 1 the vertical candidate window (a single column of up to nine rows), 2 the vertical prediction row;
    /// `columns` is 0 for both. The panel draws what it is told and reads no setting.
    func show(_ candidates: [String], notes: [String?], selected: Int, columns: Int, first: Int, total: Int, vertical: Int,
              lineRect: NSRect?, appearance: NSAppearance?, glassTint: Double)
    /// docs/spec/english-mixed.md §4.6: a one-line hint in the candidate window's place, drawn like the prediction row (`vertical` 2 when
    /// the vertical orientation is chosen, else 0) but without a number's room, an expand mark or a highlight. It is not a
    /// candidate: the session ignores a click on it. Replaces whatever was on screen without an animation; hidden by `hide()`
    /// like any other content.
    func showHint(_ text: String, vertical: Int, lineRect: NSRect?, appearance: NSAppearance?, glassTint: Double)
    func hide()
    /// Re-applies the tint to what is on screen now, without a new `show` (the slider moved while the panel is up).
    func setGlassTint(_ glassTint: Double)
    /// A mouse click on a cell, by position in what `show` last received.
    var onSelect: ((Int) -> Void)? { get set }
}

/// The keyboard layout. Since docs/spec/macos-shell.md §7 it is chosen in the input
/// method's menu and kept in a `LayoutStore` under its raw value; Info.plist has a single input
/// mode, `<bundle ID>.zhuyin`, which maps to no layout.
public enum InputMode: String, Sendable {
    case standard
    case eten

    var layout: UInt32 { self == .standard ? 0 : 1 }
}

/// Where the chosen layout is kept (docs/spec/macos-shell.md §7): the raw value of an `InputMode`. The app keeps
/// it in its own UserDefaults (the Shanjie target); ShanjieKit and the tests only have the
/// in-memory store, so a test can never write the real preference.
@MainActor
public protocol LayoutStore: AnyObject {
    var layout: String? { get set }
    /// The 標點排列 choice (docs/spec/keys-and-composition.md §8.1): `apple` or `mcbopomofo` (`PunctLayout`); absent or unknown is `apple`.
    var punctLayout: String? { get set }
}

/// The in-memory LayoutStore.
@MainActor
public final class MemoryLayoutStore: LayoutStore {
    public var layout: String?
    public var punctLayout: String?
    public init(_ layout: String? = nil, punctLayout: String? = nil) {
        self.layout = layout
        self.punctLayout = punctLayout
    }
}

/// Where the "avoid ranking sensitive words first" switch is kept (docs/spec/decoder.md §2.4):
/// `nil` means never chosen, which is on. The app keeps it in its own UserDefaults; ShanjieKit
/// and the tests only have the in-memory store, so a test can never write the real preference.
@MainActor
public protocol DemoteStore: AnyObject {
    var demote: Bool? { get set }
}

/// The in-memory DemoteStore.
@MainActor
public final class MemoryDemoteStore: DemoteStore {
    public var demote: Bool?
    public init(_ demote: Bool? = nil) { self.demote = demote }
}

/// Where the "即時預測" switch is kept (docs/spec/prediction.md §7): `nil` means never chosen, which is on.
/// Same arrangement as `DemoteStore`.
@MainActor
public protocol PredictionStore: AnyObject {
    var prediction: Bool? { get set }
    /// docs/spec/prediction.md §9.4: whether browsers hide the row for the first syllable; `nil` is off (it was on before Chrome 157 placed it right).
    var browserFirstSyllable: Bool? { get set }
}

/// The in-memory PredictionStore.
@MainActor
public final class MemoryPredictionStore: PredictionStore {
    public var prediction: Bool?
    public var browserFirstSyllable: Bool?
    public init(_ prediction: Bool? = nil, browserFirstSyllable: Bool? = nil) {
        self.prediction = prediction
        self.browserFirstSyllable = browserFirstSyllable
    }
}

/// Where the "可省略韻母" switch is kept (docs/spec/prediction.md §6): `nil` means never chosen, which is off.
/// Same arrangement as `PredictionStore`.
@MainActor
public protocol AbbreviationStore: AnyObject {
    var abbreviation: Bool? { get set }
}

/// The in-memory AbbreviationStore.
@MainActor
public final class MemoryAbbreviationStore: AbbreviationStore {
    public var abbreviation: Bool?
    public init(_ abbreviation: Bool? = nil) { self.abbreviation = abbreviation }
}

/// Where the "中英文之間自動加空格" switch is kept (docs/spec/english-mixed.md §9, §11): `nil` means never chosen, which is off.
@MainActor
public protocol SpacingStore: AnyObject {
    var spacing: Bool? { get set }
}

/// The in-memory SpacingStore.
@MainActor
public final class MemorySpacingStore: SpacingStore {
    public var spacing: Bool?
    public init(_ spacing: Bool? = nil) { self.spacing = spacing }
}

/// Where the "中英混打（實驗）" switch is kept (docs/spec/english-mixed.md §1.1, §11): `nil` means never chosen, which is on (docs/spec/english-mixed.md §1.1, §11;
/// it was off before). A saved value, either way, wins.
/// Same arrangement as `AbbreviationStore`.
@MainActor
public protocol EnglishStore: AnyObject {
    var english: Bool? { get set }
    /// The choice under it (docs/spec/english-mixed.md §11): a key typed over the symbol already in its column is English
    /// (`ok`, `rust`, `gta6`). `nil` means never chosen, which is false (docs/spec/english-mixed.md §10.1; true earlier).
    var englishOverwrite: Bool? { get set }
    /// The choice next to it (docs/spec/english-mixed.md §11, default changed by zhen-revert): keys out of Zhuyin's column order,
    /// and a tone key that makes a syllable the lexicon lacks, are English. `nil` means never chosen, which is true.
    var englishKeyOrder: Bool? { get set }
    /// The choice before it (docs/spec/english-mixed.md §1.1, §3.2): a key in a column before a filled one is never English, so a
    /// hurried reversal stays Zhuyin. `nil` means never chosen, which is true.
    var englishReversalGuard: Bool? { get set }
}

/// The in-memory EnglishStore.
@MainActor
public final class MemoryEnglishStore: EnglishStore {
    public var english: Bool?
    public var englishOverwrite: Bool?
    public var englishKeyOrder: Bool?
    public var englishReversalGuard: Bool?
    public init(_ english: Bool? = nil, overwrite: Bool? = nil, keyOrder: Bool? = nil, reversalGuard: Bool? = nil) {
        self.english = english
        self.englishOverwrite = overwrite
        self.englishKeyOrder = keyOrder
        self.englishReversalGuard = reversalGuard
    }
}

/// Where the 模糊輸入 flags are kept (docs/spec/decoder.md §6.1): bits 0-3 the four sound pairs, bit 4 the adjacent-key
/// slips, as `shanjie_engine_set_fuzzy`; `nil` means never chosen, which is 0 (all off). Same arrangement as `PredictionStore`.
/// The same store keeps the 變調與口語讀音 switch of the same settings section (docs/spec/decoder.md §6.6): `nil` means never chosen, which is on.
@MainActor
public protocol FuzzyStore: AnyObject {
    var fuzzyFlags: UInt32? { get set }
    var tone3Sandhi: Bool? { get set }
}

/// The in-memory FuzzyStore.
@MainActor
public final class MemoryFuzzyStore: FuzzyStore {
    public var fuzzyFlags: UInt32?
    public var tone3Sandhi: Bool?
    public init(_ fuzzyFlags: UInt32? = nil, tone3Sandhi: Bool? = nil) {
        self.fuzzyFlags = fuzzyFlags
        self.tone3Sandhi = tone3Sandhi
    }
}

/// Where the "部分符號使用半形" switch and its 27-bit symbol mask are kept (docs/spec/keys-and-composition.md §8.1):
/// `halfPunct` `nil` means never chosen (off); `halfPunctMask` `nil` means never chosen (`CoreEngine.halfPunctDefaultMask`).
@MainActor
public protocol HalfPunctStore: AnyObject {
    var halfPunct: Bool? { get set }
    var halfPunctMask: UInt32? { get set }
}

/// The in-memory HalfPunctStore.
@MainActor
public final class MemoryHalfPunctStore: HalfPunctStore {
    public var halfPunct: Bool?
    public var halfPunctMask: UInt32?
    public init(halfPunct: Bool? = nil, halfPunctMask: UInt32? = nil) {
        self.halfPunct = halfPunct
        self.halfPunctMask = halfPunctMask
    }
}

/// Where the "動漫與遊戲詞" switch is kept (docs/spec/lexicon-and-packs.md §4.1, §4.2): `nil` means never chosen, which is on. Same arrangement as `PredictionStore`.
@MainActor
public protocol AcgPackStore: AnyObject {
    var acgPack: Bool? { get set }
}

/// The in-memory AcgPackStore.
@MainActor
public final class MemoryAcgPackStore: AcgPackStore {
    public var acgPack: Bool?
    public init(_ acgPack: Bool? = nil) { self.acgPack = acgPack }
}

/// Where the "經典台詞" switch is kept (docs/spec/lexicon-and-packs.md §7.2, §4.1, §4.2): `nil` means never chosen, which is **off**
/// (the opposite of `AcgPackStore`: the quote pack ships off).
@MainActor
public protocol QuotePackStore: AnyObject {
    var quotePack: Bool? { get set }
}

/// The in-memory QuotePackStore.
@MainActor
public final class MemoryQuotePackStore: QuotePackStore {
    public var quotePack: Bool?
    public init(_ quotePack: Bool? = nil) { self.quotePack = quotePack }
}

/// Where the "資訊與 AI 詞" switch is kept (docs/spec/lexicon-and-packs.md §4.2, §4.3): `nil` means never chosen, which is on. Same arrangement as `AcgPackStore`.
@MainActor
public protocol ItPackStore: AnyObject {
    var itPack: Bool? { get set }
}

/// The in-memory ItPackStore.
@MainActor
public final class MemoryItPackStore: ItPackStore {
    public var itPack: Bool?
    public init(_ itPack: Bool? = nil) { self.itPack = itPack }
}

/// Where the "美妝與保養詞" switch is kept (docs/spec/lexicon-and-packs.md §4.2, §8.3): `nil` means never chosen, which is on. Same arrangement as `ItPackStore`.
@MainActor
public protocol BeautyPackStore: AnyObject {
    var beautyPack: Bool? { get set }
}

/// The in-memory BeautyPackStore.
@MainActor
public final class MemoryBeautyPackStore: BeautyPackStore {
    public var beautyPack: Bool?
    public init(_ beautyPack: Bool? = nil) { self.beautyPack = beautyPack }
}

/// Where the "迷因與實況用語" switch is kept (docs/spec/lexicon-and-packs.md §4.2, §9.3): `nil` means never chosen, which is on. Same arrangement as `BeautyPackStore`.
@MainActor
public protocol MemePackStore: AnyObject {
    var memePack: Bool? { get set }
}

/// The in-memory MemePackStore.
@MainActor
public final class MemoryMemePackStore: MemePackStore {
    public var memePack: Bool?
    public init(_ memePack: Bool? = nil) { self.memePack = memePack }
}

/// Where the candidate glass tint slider is kept (docs/spec/macos-shell.md §8.7): 0...1,
/// `nil` means never set, which is 0 (no tint). Same arrangement as `DemoteStore`.
@MainActor
public protocol GlassTintStore: AnyObject {
    var glassTint: Double? { get set }
}

/// The in-memory GlassTintStore.
@MainActor
public final class MemoryGlassTintStore: GlassTintStore {
    public var glassTint: Double?
    public init(_ glassTint: Double? = nil) { self.glassTint = glassTint }
}

/// Where the "候選窗方向" choice is kept (docs/spec/macos-shell.md §8.6.1): `true` is the vertical window, `nil`
/// means never set, which is horizontal. Same arrangement as `GlassTintStore`.
@MainActor
public protocol CandidateOrientationStore: AnyObject {
    var candidateVertical: Bool? { get set }
}

/// The in-memory CandidateOrientationStore.
@MainActor
public final class MemoryCandidateOrientationStore: CandidateOrientationStore {
    public var candidateVertical: Bool?
    public init(_ candidateVertical: Bool? = nil) { self.candidateVertical = candidateVertical }
}

/// Where the "語意校正" switch is kept (docs/spec/semantic-rerank.md §8.2): `nil` means never chosen, which is on
/// (docs/spec/semantic-rerank.md §1.2).
/// Same arrangement as `PredictionStore`. `rerankLevel` is the strength (docs/spec/semantic-rerank.md §8.2): the raw
/// value of a `RerankLevel`; `nil` or any other string is standard, like `ProfileModeStore`.
@MainActor
public protocol RerankStore: AnyObject {
    var rerank: Bool? { get set }
    var rerankLevel: String? { get set }
}

/// The in-memory RerankStore.
@MainActor
public final class MemoryRerankStore: RerankStore {
    public var rerank: Bool?
    public var rerankLevel: String?
    public init(_ rerank: Bool? = nil, level: String? = nil) {
        self.rerank = rerank
        rerankLevel = level
    }
}

/// 標點排列 (docs/spec/keys-and-composition.md §8.1): stored by raw value; `code` is the C ABI's `set_punct_layout` value.
public enum PunctLayout: String, CaseIterable, Sendable {
    /// Apple Zhuyin's punctuation keys (the default).
    case apple
    /// McBopomofo's: ten cells differ.
    case mcbopomofo

    /// The stored preference: absent or unknown is `apple`.
    public init(stored: String?) { self = stored.flatMap(PunctLayout.init(rawValue:)) ?? .apple }

    var code: UInt32 { self == .mcbopomofo ? 1 : 0 }
}

/// 語意校正的強度 (docs/spec/semantic-rerank.md §8.2): stored by raw value; `code` is the C ABI's level, fixed per case.
public enum RerankLevel: String, CaseIterable, Sendable {
    case conservative
    case standard
    case aggressive

    var code: UInt32 {
        switch self {
        case .conservative: return 0
        case .standard: return 1
        case .aggressive: return 2
        }
    }
}

/// One job's token, returned by `RerankRunner.run` (docs/spec/keys-and-composition.md §7.3). The shell keeps it as its running state
/// and hands it back to `wait`; a runner subclasses it to find the job again. Compared with `===`, never by address.
@MainActor
open class RerankHandle {
    public init() {}
}

/// Runs a rerank job off the main thread (docs/spec/semantic-rerank.md §8.1): `job.run()` on another thread, then `done` with its code on the
/// main thread. The app passes `QueueRerankRunner`; the tests pass runners they complete by hand.
@MainActor
public protocol RerankRunner: AnyObject {
    func run(_ job: RerankJob, done: @escaping @MainActor @Sendable (Int32) -> Void) -> RerankHandle

    /// Enter's bounded wait (docs/spec/keys-and-composition.md §7.3): blocks the calling (main) thread until `deadline` for the
    /// job `handle` names, and returns its code only after that job's `run()` returned; `nil` when the deadline came first. The
    /// job's `done` is still called afterwards (the shell makes that late call a no-op).
    func wait(_ handle: RerankHandle, until deadline: DispatchTime) -> Int32?
}

/// The wait object of one job of `QueueRerankRunner`: the queue's block signals it once, after the code is in the box (so a
/// woken waiter always finds the code). One per job, never shared, so a signal left by a job nobody waited for cannot end the
/// next wait early. Holds no pointer, only the semaphore and the code.
private final class RerankWaiter: Sendable {
    let signal = DispatchSemaphore(value: 0)
    let code = Mutex<Int32?>(nil)
}

private final class QueueRerankHandle: RerankHandle {
    let waiter: RerankWaiter
    init(_ waiter: RerankWaiter) { self.waiter = waiter }
}

/// The app's runner: one serial `.userInitiated` queue with a fixed label (the user is waiting at the composition for the result:
/// at `.utility`, with every core busy, a job's queueing plus compute grew from about 50 ms to over 2 s and none reached the screen,
/// mac-rerank-latency 2026-11-23). The closure holds the job wrapper (never its
/// pointer) until run returns. Two orderings put the run before the main-thread apply (RerankJob invariant 2): the code comes
/// back through `DispatchQueue.main.async`, or the main thread is woken by this job's semaphore, which is signalled only after
/// `run()` returned (Enter's bounded wait, `wait(_:until:)`, docs/spec/keys-and-composition.md §7.3). The main thread otherwise never waits for the queue.
public final class QueueRerankRunner: RerankRunner {
    private let queue = DispatchQueue(label: "com.nyanako.inputmethod.shanjie.rerank", qos: .userInitiated)

    public init() {}

    public func run(_ job: RerankJob, done: @escaping @MainActor @Sendable (Int32) -> Void) -> RerankHandle {
        let waiter = RerankWaiter()
        queue.async {
#if SHANJIE_TIMING
            Timing.shared.record(4, job.timingSeq)
#endif
            let code = job.run()
#if SHANJIE_TIMING
            Timing.shared.record(5, job.timingSeq, UInt64(UInt32(bitPattern: code)))
#endif
            waiter.code.withLock { $0 = code }  // before the signal
            waiter.signal.signal()
            DispatchQueue.main.async { done(code) }
        }
        return QueueRerankHandle(waiter)
    }

    public func wait(_ handle: RerankHandle, until deadline: DispatchTime) -> Int32? {
        guard let waiter = (handle as? QueueRerankHandle)?.waiter, waiter.signal.wait(timeout: deadline) == .success else { return nil }
        return waiter.code.withLock { $0 }
    }
}

/// Runs a prediction row job off the main thread (docs/spec/macos-shell.md §14.2): `job.run()` on another thread, then `done` with its code on the main thread.
/// The app passes `QueuePredRunner`; the tests pass a runner they complete by hand. One job at a time is the shell's rule (`Shell.enqueuePred`), not the runner's.
@MainActor
public protocol PredRunner: AnyObject {
    func run(_ job: PredJob, done: @escaping @MainActor @Sendable (Int32) -> Void)
}

/// The app's prediction runner: its own serial queue (never behind a rerank job, which takes about 50 ms), `.userInteractive` because the person is looking at
/// the row they typed for. The closure holds the job wrapper, never its pointer, until run returns; the code comes back through `DispatchQueue.main.async`, which orders the
/// background run before the main-thread apply (`PredJob` invariant 2).
public final class QueuePredRunner: PredRunner {
    private let queue = DispatchQueue(label: "com.nyanako.inputmethod.shanjie.prediction", qos: .userInteractive)

    public init() {}

    public func run(_ job: PredJob, done: @escaping @MainActor @Sendable (Int32) -> Void) {
        queue.async {
            let code = job.run()
            DispatchQueue.main.async { done(code) }
        }
    }
}

/// How the chat or formal profile is chosen (docs/spec/macos-shell.md §5.1): by the app (`chatApps` and the
/// user's per-app choices), or always one of the two.
public enum ProfileMode: String, Sendable {
    case auto
    case chat
    case formal
}

/// Where the profile mode is kept (docs/spec/macos-shell.md §5.2): the raw value of a `ProfileMode`; `nil` or any other string is
/// `auto`. Same arrangement as `LayoutStore`.
@MainActor
public protocol ProfileModeStore: AnyObject {
    var profileMode: String? { get set }
}

/// The in-memory ProfileModeStore.
@MainActor
public final class MemoryProfileModeStore: ProfileModeStore {
    public var profileMode: String?
    public init(_ profileMode: String? = nil) { self.profileMode = profileMode }
}

/// Where the per-app choices are kept (docs/spec/macos-shell.md §5.2): bundle ID to `chat` or `formal`, only for apps the user
/// switched from the menu. Read back raw, exactly as stored, and filtered entry by entry by `AppProfiles.parse`; written as a
/// whole, an empty dictionary removing the value. Same arrangement as `LayoutStore` otherwise.
@MainActor
public protocol AppProfileStore: AnyObject {
    var appProfiles: Any? { get }
    func setAppProfiles(_ profiles: [String: String])
}

/// The in-memory AppProfileStore. `appProfiles` is whatever the test put there, so a malformed value can be tried.
@MainActor
public final class MemoryAppProfileStore: AppProfileStore {
    public private(set) var appProfiles: Any?
    public init(_ appProfiles: Any? = nil) { self.appProfiles = appProfiles }
    public func setAppProfiles(_ profiles: [String: String]) { appProfiles = profiles.isEmpty ? nil : profiles }
}

/// The stored per-app choices, converted both ways (docs/spec/macos-shell.md §5.2).
@MainActor
public enum AppProfiles {
    /// Entry by entry: a root that is not a dictionary is empty; only a non-empty string key with the string value `chat` or
    /// `formal` (`ProfileMode`'s raw values, the one string table) is kept, and any other entry is skipped without affecting the
    /// valid ones (a whole-dictionary cast would drop them all, and the next write would erase them).
    public static func parse(_ raw: Any?) -> [String: UInt32] {
        guard let dict = raw as? [AnyHashable: Any] else { return [:] }
        var out: [String: UInt32] = [:]
        for (key, value) in dict {
            guard let bundle = key.base as? String, !bundle.isEmpty,
                  let mode = (value as? String).flatMap(ProfileMode.init(rawValue:)) else { continue }
            switch mode {
            case .chat: out[bundle] = Shell.chat
            case .formal: out[bundle] = Shell.formal
            case .auto: continue
            }
        }
        return out
    }

    /// What `parse` reads back.
    static func stored(_ profiles: [String: UInt32]) -> [String: String] {
        profiles.mapValues { ($0 == Shell.chat ? ProfileMode.chat : ProfileMode.formal).rawValue }
    }
}

/// Process-wide state: the single engine (about 240 MB each, so never two at once), the single
/// candidate panel and the page it shows, and which session owns the composition (docs/spec/macos-shell.md §2.2).
/// All calls happen on the main thread.
@MainActor
public final class Shell {
    /// Built-in chat apps (docs/spec/macos-shell.md §6); every other app gets the formal profile, unless the user switched it
    /// (docs/spec/macos-shell.md §5.4). A bundle ID is never passed to the core or logged; it is stored only for an
    /// app the user switched from the menu (`appProfiles`).
    static let chatApps: Set<String> = [
        "com.hnc.Discord", "jp.naver.line.mac", "com.apple.MobileSMS", "com.tinyspeck.slackmacgap",
        "ru.keepcoder.Telegram", "com.tdesktop.Telegram", "net.whatsapp.WhatsApp", "com.facebook.archon",
    ]
    static let chat: UInt32 = 0, formal: UInt32 = 1

    /// Chromium browsers (docs/spec/prediction.md §9.3): on Chrome 156 and earlier Google Docs answers an input method's first
    /// rectangle query with the view's origin, so with `browserFirstSyllableOn` (off by default since Chrome 157 places it right)
    /// the prediction row is not shown for the first syllable there. Crest and Aside were added with bundle IDs read off a machine.
    static let browserApps: Set<String> = [
        "com.google.Chrome", "com.google.Chrome.beta", "com.google.Chrome.dev", "com.google.Chrome.canary",
        "org.chromium.Chromium",
        "com.microsoft.edgemac", "com.microsoft.edgemac.Beta", "com.microsoft.edgemac.Dev", "com.microsoft.edgemac.Canary",
        "com.brave.Browser", "com.brave.Browser.beta", "com.brave.Browser.nightly",
        "company.thebrowser.Browser", "com.vivaldi.Vivaldi", "com.operasoftware.Opera", "com.operasoftware.OperaGX",
        "com.pauldavis.crest", "at.studio.AsideBrowser",
    ]

    /// docs/spec/prediction.md §9.2: at most one syllable on screen, a run of zhuyin symbols and tones counting as one and
    /// every other character as one ("ㄘㄜ", "測" and "" are; "測ㄕ" is not).
    static func singleSyllable(_ preedit: String) -> Bool {
        var count = 0
        var inZhuyin = false
        for u in preedit.unicodeScalars {
            let zhuyin: Bool
            switch u.value {
            case 0x3105...0x3129, 0x02CA, 0x02C7, 0x02CB, 0x02D9: zhuyin = true
            default: zhuyin = false
            }
            if !zhuyin || !inZhuyin { count += 1 }
            if count > 1 { return false }
            inZhuyin = zhuyin
        }
        return true
    }

    /// The one place the profile is decided (docs/spec/macos-shell.md §5.1). `auto`: no bundle ID is formal, as before; then the
    /// user's choice for the app; then `chatApps`.
    static func profile(bundle: String?, mode: ProfileMode, overrides: [String: UInt32]) -> UInt32 {
        switch mode {
        case .chat: return chat
        case .formal: return formal
        case .auto:
            guard let bundle, !bundle.isEmpty else { return formal }
            return overrides[bundle] ?? (chatApps.contains(bundle) ? chat : formal)
        }
    }

    private let resources: URL
    /// s3e: the converted system punctuation table, `nil` when unavailable (the core keeps its own).
    private let punctuation: String?
    /// s3f: Apple's punctuation names; empty when unavailable (candidates show without names).
    private let names: [String: String]
    private let layoutStore: LayoutStore
    private let demoteStore: DemoteStore
    /// sw: whether the core's demotion table applies (default on); sent to every engine `build()` makes.
    private(set) var demoteOn = true
    private let predictionStore: PredictionStore
    /// V3: whether the prediction row is computed (default on); sent to every engine `build()` makes.
    private(set) var predictionOn = true
    /// docs/spec/prediction.md §9.4: hide the passive prediction row for the first syllable in `browserApps` (default off; for Chrome 156 and earlier).
    private(set) var browserFirstSyllableOn = false
    private let abbreviationStore: AbbreviationStore
    /// docs/spec/prediction.md §6: the abbreviation composer (default off); sent to every engine `build()` makes, next to the prediction switch.
    private(set) var abbreviationOn = false
    /// Whether the abbreviation switch is offered at all (menu item, settings toggle). The app passes `shipsAbbreviation`. Hidden
    /// means always off; the stored value is neither read nor written.
    public let showsAbbreviation: Bool
    /// What the app passes as `showsAbbreviation`: the switch is offered (default off), with the key-order composer, the fixed R3
    /// cuts and the mixed row of docs/spec/prediction.md §6. The macOS shell never turns the candidate length cap on (§7: iOS only).
    public static let shipsAbbreviation = true
    private let spacingStore: SpacingStore
    /// cjk-spacing: space between Han and ASCII letters or digits in the text the shell commits (default off).
    private(set) var spacingOn = false
    private let englishStore: EnglishStore
    /// zhen-mixed: the experimental English window (default on since docs/spec/english-mixed.md §1.1, §11; absent in the store is on, a saved off stays off); sent to every engine `build()` makes. Unlike the abbreviation
    /// switch it ships (the app shows it).
    private(set) var englishOn = false
    /// docs/spec/english-mixed.md §11: whether a key typed over the symbol already in its column is English (default false since
    /// docs/spec/english-mixed.md §10.1: `UserDefaults` key `englishOverwrite`, absent is false); sent to every
    /// engine `build()` makes. Only matters while `englishOn`.
    private(set) var englishOverwriteOn = false
    /// docs/spec/english-mixed.md §11 with zhen-revert's default: whether keys out of Zhuyin's column order, and a tone key that makes a
    /// syllable the lexicon lacks, are English (default true: `UserDefaults` key `englishKeyOrder`, absent is true, a saved false stays
    /// false); sent to every engine `build()` makes. Only matters while `englishOn`.
    private(set) var englishKeyOrderOn = true
    /// docs/spec/english-mixed.md §1.1, §3.2: whether a key in a column before a filled one is never English (default true: `UserDefaults` key
    /// `englishReversalGuard`, absent is true); sent to every engine `build()` makes. Only matters while `englishOn`.
    private(set) var englishReversalGuardOn = true
    private let fuzzyStore: FuzzyStore
    /// docs/spec/decoder.md §6.1: the 模糊輸入 flags (default 0, all off; bits as `shanjie_engine_set_fuzzy`); sent to every engine
    /// `build()` makes. Only the bits the core knows are kept.
    private(set) var fuzzyFlags: UInt32 = 0
    /// What `build()` sent to each engine it made, in order (test hook, like `rerankSent`).
    private(set) var fuzzySent: [UInt32] = []
    /// docs/spec/decoder.md §6.6: the 變調與口語讀音 switch (default true: `UserDefaults` key `tone3Sandhi`, absent is true); sent to every engine `build()` makes.
    private(set) var tone3On = true
    /// What `build()` sent to each engine it made, in order (test hook, like `fuzzySent`).
    private(set) var tone3Sent: [Bool] = []
    private let acgPackStore: AcgPackStore
    /// The ACG word pack (default on): a layer over the always-on lexicon that is fixed when the engine is created, so a change builds another engine
    /// (in the background, sharing the lexicon and the models: only the layer is built).
    private(set) var acgPackOn = true
    /// The pack's source date for the grey menu line (docs/spec/lexicon-and-packs.md §4.5): `latest_source_revision` of `Resources/packs/acg.json`
    /// as a UTC date, read once at init. `nil` (file or field missing or unreadable) means no line.
    let acgDataDate: String?
    private let quotePackStore: QuotePackStore
    /// The classic quote pack (default off, docs/spec/lexicon-and-packs.md §7.2, §4.1, §4.2): a bit of the same packs mask as the ACG pack, so a change rebuilds the engine too.
    private(set) var quotePackOn = false
    private let itPackStore: ItPackStore
    /// The IT+AI word pack (default on, docs/spec/lexicon-and-packs.md §4.2, §4.3): a layer over the lexicon like the ACG pack, so a change builds another engine.
    private(set) var itPackOn = true
    private let beautyPackStore: BeautyPackStore
    /// The beauty and skincare word pack (default on, docs/spec/lexicon-and-packs.md §4.2, §8.3): a layer over the lexicon like the IT pack, so a change builds another engine.
    private(set) var beautyPackOn = true
    private let memePackStore: MemePackStore
    /// The meme and livestream slang pack (default on, docs/spec/lexicon-and-packs.md §4.2, §9.3): a layer over the lexicon like the beauty pack, so a change builds another engine.
    private(set) var memePackOn = true
    /// The packs in the settings order: mask bit, file in the packs directory, menu title. `packMask`, the missing-file check and the menu line all read this.
    private static let packTable: [(bit: UInt32, file: String, title: String)] = [
        (CoreEngine.packACG, "acg-add.tsv", MenuEntry.Text.acgPack),
        (CoreEngine.packQuotes, "quotes-add.tsv", MenuEntry.Text.quotePack),
        (CoreEngine.packIT, "it-add.tsv", MenuEntry.Text.itPack),
        (CoreEngine.packBeauty, "beauty-add.tsv", MenuEntry.Text.beautyPack),
        (CoreEngine.packMeme, "meme-add.tsv", MenuEntry.Text.memePack),
    ]
    /// The mask `build()` passes to `shanjie_engine_new_packs`: one bit per switch that is on. The quote switch never chosen is off and the
    /// IT, beauty and meme switches never chosen are on, so an app that never touched any builds with the ACG, IT, meme and beauty bits (29).
    var packMask: UInt32 { (acgPackOn ? CoreEngine.packACG : 0) | (quotePackOn ? CoreEngine.packQuotes : 0) | (itPackOn ? CoreEngine.packIT : 0) | (memePackOn ? CoreEngine.packMeme : 0) | (beautyPackOn ? CoreEngine.packBeauty : 0) }
    /// The pack bits the current engine was really built with (docs/spec/lexicon-and-packs.md §4.2, §4.3): `packMask` when that build worked, less the bits
    /// whose file is missing (the core loads nothing for them); 0 after the pack-less retry and 0 with no engine. The menu's 已開啟的詞包 section reads this, never the stored choices.
    private(set) var loadedPackMask: UInt32 = 0
    /// The names of the loaded packs in the settings order, one line each in the menu's 已開啟的詞包 section.
    var loadedPackTitles: [String] {
        Shell.packTable.compactMap { loadedPackMask & $0.bit != 0 ? $0.title : nil }
    }
    private let shiftToggleStore: ShiftToggleStore
    /// docs/spec/keys-and-composition.md §9.1: a lone Shift tap switches between Chinese and English (default off since
    /// docs/spec/english-mixed.md §10.1). Off: `flagsChanged` is not handled, the states below are cleared and the
    /// core is back to `set_ascii(0)`.
    private(set) var shiftToggleOn = false
    let shiftHint: ShiftHintPanel?
    let englishNoticeStore: EnglishNoticeStore
    let englishNotice: EnglishNoticePanel?
    /// docs/spec/english-mixed.md §10.3: the next keyDown of any session shows the window. Process-wide, so the order of one app's
    /// deactivate and the next app's activate does not matter. Set by `Session.activate` while the store says pending; cleared when the
    /// window is shown; the window's buttons clear the store itself.
    var englishNoticeArmed = false
    /// Set by the app: opens the settings window on the 選字 page (the notice's 打開設定 button).
    public var onOpenCandidateSettings: (() -> Void)?
    /// Holds the chosen side too (`ShiftTap.side`): read from the store at start, kept when the toggle rebuilds it, changed by `setShiftSide`.
    var shiftTap = ShiftTap()
    /// docs/spec/keys-and-composition.md §9.1: which Shift key's lone tap switches (default both).
    public var shiftSide: ShiftTap.Side { shiftTap.side }
    /// docs/spec/keys-and-composition.md §8.1: the punctuation layout (default Apple Zhuyin's); sent to every engine `build()` makes and on every change.
    public private(set) var punctLayout = PunctLayout.apple
    private let halfPunctStore: HalfPunctStore
    /// docs/spec/keys-and-composition.md §8.1: whether selected symbol keys send half-width characters directly (default off); sent to every engine `setUp` configures.
    public private(set) var halfPunctOn = false
    /// docs/spec/keys-and-composition.md §8.1: the 27-bit symbol mask kept even while `halfPunctOn` is off; unknown bits are masked off on load and write.
    public private(set) var halfPunctMask: UInt32 = CoreEngine.halfPunctDefaultMask
    var effectiveHalfPunctMask: UInt32 { halfPunctOn ? halfPunctMask : 0 }
    /// What `setUp` sent to each engine it configured, in order (test hook, like `fuzzySent`).
    private(set) var halfPunctSent: [UInt32] = []
    /// docs/spec/macos-shell.md §13: the in-memory diagnostic log of the Shift toggle.
    public let diag: DiagLog
    /// docs/spec/macos-shell.md §13.1 (`flags`): the system's running count of `flagsChanged` events in this login session
    /// (`CGEventSource.counterForEventType`, no permission needed), passed by the app. The default 0 never moves, so a shell built
    /// without it (every test but the `flags` ones) records no `flags` line.
    let flagsCounter: () -> UInt32
    /// How many `flagsChanged` events any session's `handle` was given, wrapping. Only ever compared with `flagsCounter` into the
    /// three values of a `flags` line; never logged, printed or exported.
    private(set) var flagsSeen: UInt32 = 0
    /// One entry per session between its `activate` and its `deactivate`: the two counts at the activate, and whether secure input
    /// was seen since (then no `flags` line). The differences are process-wide: overlapping intervals count the same events.
    /// Emptied when the diagnostic log is (`DiagLog.onClear`) or is found off.
    private var flagsIntervals: [FlagsInterval] = []
    private struct FlagsInterval {
        weak var session: Session?
        let system: UInt32
        let seen: UInt32
        var void: Bool
    }

    /// Called first by every `Session.handle`.
    func flagsHandle(_ event: NSEvent?) {
        if event?.type == .flagsChanged { flagsSeen &+= 1 }
        flagsObserve()
    }

    /// One observation point (any session's handle, activate, deactivate): the log off drops every interval; secure input voids every
    /// open one. Asks `isSecureInput` only while an interval is open.
    private func flagsObserve() {
        guard !flagsIntervals.isEmpty else { return }
        guard diag.enabled else { flagsIntervals = []; return }
        if isSecureInput() { for i in flagsIntervals.indices { flagsIntervals[i].void = true } }
    }

    /// `session` was activated: its interval starts here unless it already has one (a second activate keeps the first start).
    func flagsBegin(_ session: Session) {
        flagsIntervals.removeAll { $0.session == nil }  // sessions released without a deactivate
        if diag.enabled, !flagsIntervals.contains(where: { $0.session === session }) {
            flagsIntervals.append(FlagsInterval(session: session, system: flagsCounter(), seen: flagsSeen, void: !shiftToggleOn))
        }
        flagsObserve()
    }

    /// `session` was deactivated: ends its interval, if it has one, and gives what to record: `nil` for no interval, a void one, the
    /// log or the Shift toggle off, or a system count that did not move.
    func flagsEnd(_ session: Session) -> DiagLog.Delivery? {
        flagsObserve()
        guard let i = flagsIntervals.firstIndex(where: { $0.session === session }) else { return nil }
        let start = flagsIntervals.remove(at: i)
        guard !start.void, shiftToggleOn else { return nil }
        return DiagLog.delivery(system: flagsCounter() &- start.system, seen: flagsSeen &- start.seen)
    }
    /// Seconds since the latest mouse-button press (left, right, other) in this login session; a test replaces it. No permission needed.
    var mouseAgo: () -> TimeInterval = {
        [CGEventType.leftMouseDown, .rightMouseDown, .otherMouseDown]
            .map { CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: $0) }.min() ?? .infinity
    }
    /// The system uptime, the clock `NSEvent.timestamp` uses; a test replaces it.
    var uptime: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    /// docs/spec/english-mixed.md §11: CLOCK_MONOTONIC, which `man clock_gettime` says "will continue to increment while the system is
    /// asleep" (`uptime` does not), so a lid closed for an hour counts as a long pause; not observed across a real sleep. A test replaces it.
    var idleClock: () -> TimeInterval = { Double(clock_gettime_nsec_np(CLOCK_MONOTONIC)) / 1_000_000_000 }
    /// docs/spec/english-mixed.md §11: when the last typing key (or a Shift-tap hint) came, on `idleClock`. `nil` means the next typing
    /// key shows the 英/中 hint: set by activation and by an owner change, and before any typing.
    var lastTypingAt: TimeInterval?
    /// docs/spec/keys-and-composition.md §9.4: a pause at least this long before a typing key shows the 英/中 hint again. Picked, not measured; tune it on a device.
    static let modeHintIdleSeconds: TimeInterval = 30
    /// What the latest `build()` sent its engine as `set_ascii` (test hook); `nil` before the first build.
    private(set) var lastBuiltAscii: Bool?
    /// The composition cursor (UTF-16) of the last snapshot applied: where the Shift hint anchors while composing.
    var composingCursor = 0
    /// docs/spec/keys-and-composition.md §9.2: the apps (bundle ID, `""` for a client with none) whose state is English. In memory only: a restart
    /// of the input method puts every app back to Chinese.
    var asciiApps: Set<String> = []
    /// What the current engine was last told by `set_ascii` (the engine is the owner's; `build()` sends it again to a new one).
    var engineAscii = false
    private let glassTintStore: GlassTintStore
    private let candidateOrientationStore: CandidateOrientationStore
    /// The orientation setting (default horizontal); sent to every engine `build()` makes and on every change (candidate-vertical
    /// docs/spec/macos-shell.md §8.6.1). A candidate window already open keeps the orientation it opened with, so a change reaches the
    /// next window. The core also re-renders a prediction row that is on screen in the new orientation (docs/spec/macos-shell.md §8.6.4); with the
    /// setting only in the settings window, where clicking is inferred (not measured) to commit the composition and hide the
    /// panel, that is reachable through the API and the tests but not observable from the window as shipped.
    public private(set) var candidateVertical = false
    private let rerankStore: RerankStore
    /// docs/spec/semantic-rerank.md §8.2: whether the core makes rerank jobs (default on since S7h: on, with a
    /// break rate <= 0.5%); sent to every engine `build()` makes and on every change.
    private(set) var rerankOn: Bool
    /// The small model's file in Resources (docs/spec/semantic-rerank.md §8.3). The only path it is loaded from: `build()` and the selftest join it to
    /// `resources`; no init parameter, defaults key or environment variable names another.
    static let tinyLMFile = "tinylm.sjtl"
    /// docs/spec/semantic-rerank.md §4.6: the colloquial table (常談 SJ-CL), in Resources next to the other model files.
    static let colloquialFile = "colloquial.sjlm"
    private let rerankRunner: RerankRunner
    /// The job with the runner (docs/spec/semantic-rerank.md §8.1: one at a time), nil when none. Its completion is handled once: by the runner's
    /// `done` or by Enter's bounded wait, whichever comes first; the other finds it no longer here (`rerankFinished`).
    private var rerankRunning: RunningRerank?
    /// docs/spec/keys-and-composition.md §7.3: the longest Enter waits for the rerank (ms), in total. 33 to 84 ms was the last job's
    /// time in PUNCT-0's VM measurement, so the limit is above the largest; on the Mac dev302's per-row p95 is
    /// 12.6 ms. The exception §7.3 makes: only Enter waits, and only while a job of this session runs or is queued.
    static let ENTER_RERANK_WAIT_MS = 100
    /// The limit `Session.handle` uses on Enter; the tests replace it (the real-queue test gives it 10 s, the shipping value is asserted apart).
    var enterRerankWaitMS = Shell.ENTER_RERANK_WAIT_MS
    /// The latest job taken while another ran. A newer one replaces it, and the replaced job is freed as it is dropped here.
    private var rerankPending: PendingRerank?

    // MARK: the prediction row in the background (docs/spec/macos-shell.md §14)

    private let predictionAsyncStore: PredictionAsyncStore
    private let predRunner: PredRunner
    /// Whether the current engine was told `set_pred_async(true)`: the preference as read when it was built (absent means on).
    private(set) var predictionAsyncOn = false
    /// The timing log (off unless the diagnostic preference is set) and its counters.
    public let predLog = PredTimingLog()
    /// A job taken for `session` from `engine`, with the key it belongs to. Weak, like `PendingRerank`.
    private struct PendingPred {
        let job: PredJob
        weak var session: Session?
        weak var engine: CoreEngine?
        let seq: Int
    }
    /// The job with the runner (compared with ===), and the one job that waits: only the latest waits.
    @MainActor
    private final class RunningPred {
        let job: PredJob
        weak var session: Session?
        weak var engine: CoreEngine?
        let seq: Int
        init(_ p: PendingPred) {
            job = p.job
            session = p.session
            engine = p.engine
            seq = p.seq
        }
    }
    private var predRunning: RunningPred?
    private var predQueued: PendingPred?
    /// Jobs handed to the runner so far (test hook, like `rerankTaken`).
    private(set) var predTaken = 0
    /// `CoreEngine.predTake`, `PredJob.apply(on:)` and the free: the tests replace them like `rerankTake`, `rerankApply` and `rerankFree`.
    var predFree: @Sendable (OpaquePointer) -> Void = { shanjie_pred_free($0) }
    var predTake: (CoreEngine, @escaping @Sendable (OpaquePointer) -> Void) -> (PredJob?, Int32) = { $0.predTake(free: $1) }
    var predApply: (PredJob, CoreEngine) -> CoreResult = { $0.apply(on: $1) }
    /// docs/spec/macos-shell.md §14.3: how long a row waits for its job (ms) before it is hidden, and how the timer is made. The tests replace the second one
    /// to fire it by hand; a timer that fires after the wait ended (or after another one began) finds `predWaitGen` changed and does nothing.
    var predWaitMS = 100
    var predSchedule: (Int, @escaping @MainActor @Sendable () -> Void) -> Void = { ms, fire in
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(ms)) { MainActor.assumeIsolated { fire() } }
    }
    /// The waiting state: set when an output took a new job, ended by a row (or window, or hint) in an output, by an output that took none while nothing is owed
    /// any more, by the timer, and by anything that draws or hides the panel. While it is set the row on screen is the previous one and clicks on it send nothing.
    private(set) var predWaitGen = 0
    private(set) var predWaiting = false
    private var predWaitSeq = 0
    /// Whether the panel shows a passive prediction row now (no window, no entered row, no hint).
    private(set) var rowShown = false
    /// docs/spec/macos-shell.md §14.5: set when an output hid the row while a job was still coming, so that the job's apply that draws it again is counted a flicker.
    var flickerArmed = false
    /// Jobs taken from the core; the tests compare it with the frees.
    private(set) var rerankTaken = 0
    /// Frees a job; every wrapper calls it once from its deinit. The tests count here.
    var rerankFree: @Sendable (OpaquePointer) -> Void = { shanjie_rerank_free($0) }
    /// `CoreEngine.rerankTake`; the tests replace it to see a non-zero take handled.
    var rerankTake: (CoreEngine, @escaping @Sendable (OpaquePointer) -> Void) -> (RerankJob?, Int32) = { $0.rerankTake(free: $1) }
    /// `RerankJob.apply(on:)`; the tests replace it to see apply's non-zero codes other than 5 handled.
    var rerankApply: (RerankJob, CoreEngine) -> CoreResult = { $0.apply(on: $1) }
    /// Every value `build()` passed to `setRerank`, in order (the tests read it: a nil store must send true, not nothing).
    private(set) var rerankSent: [Bool] = []
    /// How many engines the builds have tried to make (test hook, like `rerankSent`): the fall-back order is asserted by counting them.
    private(set) var engineBuilds = 0
    /// docs/spec/macos-shell.md §2.1, docs/spec/lexicon-and-packs.md §4.1: where a pack switch builds its engine, off the main thread. The app passes `QueuePackBuilder`, the tests
    /// builders they complete by hand.
    private let packBuilder: PackBuilder
    /// A build is with the builder (at most one at a time).
    private var buildInFlight = false
    /// A finished build waiting for the composition to end (docs/spec/macos-shell.md §2.1); a switch or a layout change frees it.
    private var ready: PackBuildResult?
    /// Whether a finished build waits for the composition to end (test hook).
    var hasReady: Bool { ready != nil }
    /// What the current engine was asked for when it was built (the pack mask and the layout), not what it loaded: a pack whose file is missing or broken
    /// makes the two differ, and the stale check and the decision to build again compare the asked-for values only. `nil` with no engine.
    private var engineRequested: (mask: UInt32, layout: UInt32)?
    /// Whether the current engine has the model, the small model and the colloquial table loaded: only then does a pack switch share them (`shanjie_engine_share`).
    private var engineAllLoaded = false
    /// Test hooks (like `rerankFree`): each engine's free and each shared-parts handle's free, and the core call that builds from the shared parts. Read when a build starts.
    var engineFree: @Sendable (OpaquePointer) -> Void = { shanjie_engine_free($0) }
    var sharedFree: @Sendable (OpaquePointer) -> Void = { shanjie_shared_free($0) }
    var packBuildOps = PackBuildOps()
    /// Engines made and freed so far, whichever thread did it; the tests assert that at most two live.
    let engineCounter = EngineCounter()
    /// For each finished build in order, whether it used the shared parts (test hook).
    private(set) var packBuildShared: [Bool] = []
    /// How long each swap took on the main thread, from its start to the new engine being the current one (nanoseconds; the benchmark and the tests read it).
    private(set) var installNanos: [UInt64] = []
    /// Rerank strength (docs/spec/semantic-rerank.md §8.2): the stored level, sent to every engine `build()` makes and on every change.
    private(set) var rerankLevel: RerankLevel
    /// Every level code sent to an engine, by `build()` and by `setRerankLevel`, in order (the tests read it, as `rerankSent`).
    private(set) var rerankLevelSent: [UInt32] = []
    /// `shanjie_engine_rerank_levels` of the current engine after `build()` loaded the small model (0 without one).
    private(set) var rerankLevels: UInt32 = 0
    /// Whether the current engine has the small model (set by every `build()`): false when there is no engine, when load_lm
    /// failed (load_tinylm is then skipped) or when load_tinylm returned non-zero. Without it no job is ever made.
    private(set) var rerankAvailable = false
    /// The 語意校正 menu item and settings toggle are enabled only when the switch can do something: the demotion table on (the
    /// core makes no job without it, F11) and the small model loaded. The checkmark still shows the stored choice.
    var rerankEnabled: Bool { demoteOn && rerankAvailable }
    /// The settings window's 強度 control (docs/spec/semantic-rerank.md §8.2) is enabled only when the switch is on and can do something, and the loaded
    /// model offers the conservative and the aggressive set (a version 3 file); otherwise it shows greyed with the stored choice.
    var rerankLevelEnabled: Bool { rerankOn && rerankEnabled && rerankLevels & 0b101 == 0b101 }
    /// The 中英混打（實驗） menu item and settings toggle, likewise: the standard layout (the core records no
    /// shadow in the Eten layout, docs/spec/english-mixed.md §1.2, so the switch would do nothing there). The checkmark still shows the choice.
    var englishEnabled: Bool { mode == .standard }
    /// The adjacent-key checkbox of 模糊輸入: the core's neighbour table is the standard layout's keyboard, so bit 4 does nothing
    /// in the Eten layout and the checkbox is greyed there (the value is kept; docs/spec/decoder.md §6.1).
    var fuzzyAdjacentEnabled: Bool { mode == .standard }
    /// The 重打同一個位置算英文 choice under it is enabled on the same condition and while the switch itself is on.
    var englishOverwriteEnabled: Bool { englishEnabled && englishOn }
    /// The 依按鍵順序判斷英文 choice is greyed on the same condition as the overwrite choice.
    var englishKeyOrderEnabled: Bool { englishOverwriteEnabled }
    /// The 快打時鍵序顛倒不當英文 choice is greyed unless the key-order choice is enabled and on (the setting is kept). Trigger (b) and the tone
    /// moved up need the key-order choice on; the digit layer's reading of a hurried syllable (docs/spec/english-mixed.md §7.4) does not, and goes by
    /// the kept setting while the choice is greyed.
    var englishReversalGuardEnabled: Bool { englishKeyOrderEnabled && englishKeyOrderOn }

    /// A job waiting for the runner, with the session and engine it was taken for. Weak: a waiting job keeps neither alive,
    /// and an identity is never compared by address.
    private struct PendingRerank {
        let job: RerankJob
        weak var session: Session?
        weak var engine: CoreEngine?
    }
    /// The job with the runner: the same three, and the runner's handle. Compared with ===, so a new job on an old one's address is
    /// still another job.
    @MainActor
    private final class RunningRerank {
        let job: RerankJob
        weak var session: Session?
        weak var engine: CoreEngine?
        var handle: RerankHandle?
        init(_ p: PendingRerank) {
            job = p.job
            session = p.session
            engine = p.engine
        }
    }
    private let profileModeStore: ProfileModeStore
    private let appProfileStore: AppProfileStore
    /// docs/spec/macos-shell.md §5.2: both read once at init, then changed only through the setters below.
    public private(set) var profileMode = ProfileMode.auto
    /// Bundle ID to profile, only where it differs from `chatApps` (docs/spec/macos-shell.md §5.3).
    public private(set) var appProfiles: [String: UInt32] = [:]
    /// The `vertical` value (0, 1 or 2) of what the panel shows now; 0 once it hid. Page Up / Down go to the core only while
    /// it is 1, the vertical candidate window (docs/spec/macos-shell.md §8.6.2); the vertical prediction row, 2, does not count.
    private(set) var shownVertical = 0
    /// The `selected` of what the panel shows now (-1: no candidate window and no entered prediction row, also after it hid).
    /// Enter does not wait for a rerank while it is >= 0: the core applies none then (docs/spec/keys-and-composition.md §7.3).
    private(set) var candidateSelected = -1
    var verticalOpen: Bool { shownVertical == VerticalLayout.candidates }
    /// Posted (object: this shell) after any setting changes, from the menu or the settings window;
    /// the window's model re-reads on it (docs/spec/macos-shell.md §9.3).
    public static let didChangeSettings = Notification.Name("ShanjieShellDidChangeSettings")
    let panel: CandidatePanel
    let isSecureInput: () -> Bool
    private(set) var engine: CoreEngine?
    private(set) var mode: InputMode = .standard
    private(set) var profile: UInt32 = Shell.chat
    /// S4: the learning directory (docs/spec/learning.md §10), `nil` for none (no file is opened or written).
    let learningDirectory: URL?
    /// The last `shanjie_engine_learning_open` of the current engine failed.
    var learningOpenFailed = false
    /// The clear's confirmation and failure windows (docs/spec/learning.md §10).
    let dialogs: LearningDialogs

    /// The owning session. "Still valid" means this weak reference is not nil; an address
    /// (ObjectIdentifier) is never used, as a freed controller's address can be reused.
    weak var owner: Session?
    /// Whether the composition (as last applied to a client) is non-empty. Its end lets a finished pack build take over (`scheduleInstall`).
    var composing = false {
        didSet { if !composing && oldValue { scheduleInstall() } }
    }
    /// The last `lineRect` answer and the preedit and cursor it was asked for. Asking the client is a
    /// synchronous IPC on the key path, so a pure selection move (same preedit and cursor) reuses it.
    /// Cleared whenever the panel hides: commit, reset, owner change.
    var lineCache: (preedit: String, cursor: Int, rect: NSRect?)?
    /// docs/spec/english-mixed.md §4.6: the hint is anchored at the start of the open English run, and the `lineRect` answer for that
    /// start is kept for the run's lifetime, so only a run's first key asks the client. Cleared when the hint goes.
    var hintAnchor: (start: Int, rect: NSRect?)?
    /// Whether the hint is what the panel shows now. A click on it is not a candidate pick (`Session.candidateSelected`).
    private(set) var hintShown = false

    /// `latest_source_revision` ("2026-10-06T00:08:14Z") of the manifest at `url` as a UTC "yyyy-MM-dd"; `nil` for anything else.
    static func readAcgDataDate(_ url: URL) -> String? {
        guard let data = try? Data(contentsOf: url),
              let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let stamp = json["latest_source_revision"] as? String,
              let date = ISO8601DateFormatter().date(from: stamp) else { return nil }
        let utc = DateFormatter()
        utc.locale = Locale(identifier: "en_US_POSIX")
        utc.timeZone = TimeZone(identifier: "UTC")
        utc.dateFormat = "yyyy-MM-dd"
        return utc.string(from: date)
    }

    /// `resources`: the absolute Resources directory holding the lexicon files and bigram.sjlm.
    /// `panel`: the one candidate panel (an NSPanel in the app).
    /// `isSecureInput`: IsSecureEventInputEnabled in the app (Carbon lives in the executable only);
    /// tests pass a fake.
    /// `layoutStore`: the chosen layout. Required, with no default, so the app cannot silently
    /// start without its preference (docs/spec/macos-shell.md §7); a missing or unknown value is the standard
    /// layout.
    /// `learningDirectory`: where the core keeps learning.tsv (docs/spec/learning.md §10), `Shell.learningURL()`
    /// in the app; tests pass a temporary directory or nil. Required, with no default, so no caller
    /// can reach the real Application Support by omission.
    /// `dialogs`: the clear's windows (`AlertDialogs` in the app; tests answer for the user). Required,
    /// so a build cannot ship a clear that silently does nothing.
    /// `demoteStore`: the demotion switch (sw). Required, with no default, like `layoutStore`: the app passes
    /// its UserDefaults-backed store, tests the in-memory one.
    /// `predictionStore`: the prediction switch (docs/spec/prediction.md §7). Required, like `demoteStore`.
    /// `abbreviationStore`: the abbreviation switch (docs/spec/prediction.md §6). Required, like `predictionStore`.
    /// `englishStore`: the 中英混打 switch (docs/spec/english-mixed.md §1.1, §11). Required, like `abbreviationStore`.
    /// `acgPackStore`: the ACG word pack switch (docs/spec/lexicon-and-packs.md §4.1). Required, like `demoteStore`.
    /// `quotePackStore`: the classic quote pack switch (docs/spec/lexicon-and-packs.md §7.2, §4.1, §4.2). Required, like `acgPackStore`.
    /// `itPackStore`: the IT+AI word pack switch (docs/spec/lexicon-and-packs.md §4.2, §4.3). Defaults to an in-memory store so the many test rigs need not name it; the app passes its own.
    /// `beautyPackStore`: the beauty and skincare word pack switch (docs/spec/lexicon-and-packs.md §4.2, §8.3). Defaults to an in-memory store like `itPackStore`; the app passes its own.
    /// `memePackStore`: the meme and livestream slang pack switch (docs/spec/lexicon-and-packs.md §4.2, §9.3). Defaults to an in-memory store like `beautyPackStore`; the app passes its own.
    /// `glassTintStore`: the candidate glass tint (docs/spec/macos-shell.md §8.7). Required, like `demoteStore`.
    /// `candidateOrientationStore`: the candidate window's orientation (docs/spec/macos-shell.md §8.6.1). Required, like `glassTintStore`.
    /// `rerankStore`: the 語意校正 switch (docs/spec/semantic-rerank.md §8.2). Required, like `predictionStore`.
    /// `rerankRunner`: runs rerank jobs off the main thread (docs/spec/semantic-rerank.md §8.1). Required, with no default: the app passes
    /// `QueueRerankRunner`, the tests a runner they complete by hand.
    /// `profileModeStore`, `appProfileStore`: how chat or formal is chosen and the per-app choices (docs/spec/macos-shell.md §5.2).
    /// Required, like `glassTintStore`.
    /// `packBuilder`: builds the engine of a pack switch off the main thread (docs/spec/macos-shell.md §2.1). The default builds on the calling thread, for the
    /// rigs that do not test it; the app passes `QueuePackBuilder`, the pack tests builders they complete by hand.
    /// `fuzzyStore`: the 模糊輸入 flags (docs/spec/decoder.md §6.1). The default (in memory, all off) is for the tests; the app passes its
    /// UserDefaults-backed store.
    /// `punctuationTable`: Apple's punctuation candidate table (s3e); tests pass another path.
    /// `punctuationNames`: Apple's punctuation names (s3f); tests pass another path.
    /// `spacingStore`: the 中英文之間自動加空格 switch (docs/spec/english-mixed.md §9, §11). Required, with no default, like the other stores.
    /// `shiftToggleStore`, `shiftHint`: the 單按 Shift 切換中英 switch and its 英/中 hint window (docs/spec/keys-and-composition.md §9.1, §9.4). The defaults (in
    /// memory, no window) are for the tests; the app passes its own.
    /// `diagLogStore`: the 記錄偶發問題的診斷資料 switch (docs/spec/macos-shell.md §13); the default (in memory, on) is for the tests.
    /// `flagsCounter`: the system's count of `flagsChanged` events (docs/spec/macos-shell.md §13.1); the default (always 0) is for the tests.
    /// `englishNoticeStore`, `englishNotice`: the one-time explanation window of the English defaults change and whether it is still owed
    /// (docs/spec/english-mixed.md §10.3). The defaults (in memory, not owed, no window) are for the tests; the app passes its own.
    /// `showsAbbreviation`: whether the abbreviation switch is offered. The default `true` is for the tests; the app passes
    /// `Shell.shipsAbbreviation`, which the tests read.
    /// `halfPunctStore`: the 部分符號使用半形 switch and its 27-bit symbol mask (docs/spec/keys-and-composition.md §8.1). The default (in
    /// memory, off) is for the tests; the app passes its own.
    /// `predictionAsyncStore`, `predRunner`: the diagnostic preferences of the prediction row's background mode and the timing log, and the runner of its jobs
    /// (docs/spec/macos-shell.md §14). The defaults (in memory with the background mode off, so the synchronous behaviour every other test rig expects; the
    /// app's queue runner) are for the tests; the app passes the `defaults`-backed store (absent means on) and `QueuePredRunner`.
    public init(resources: URL, panel: CandidatePanel, isSecureInput: @escaping () -> Bool,
                layoutStore: LayoutStore, learningDirectory: URL?, dialogs: LearningDialogs,
                demoteStore: DemoteStore, predictionStore: PredictionStore, abbreviationStore: AbbreviationStore, englishStore: EnglishStore, acgPackStore: AcgPackStore, quotePackStore: QuotePackStore,
                glassTintStore: GlassTintStore, candidateOrientationStore: CandidateOrientationStore,
                rerankStore: RerankStore, rerankRunner: RerankRunner,
                profileModeStore: ProfileModeStore, appProfileStore: AppProfileStore,
                packBuilder: PackBuilder = ImmediatePackBuilder(),
                fuzzyStore: FuzzyStore = MemoryFuzzyStore(),
                punctuationTable: URL = PunctuationTable.systemURL,
                punctuationNames: URL = PunctuationNames.systemURL,
                showsAbbreviation: Bool = true,
                spacingStore: SpacingStore,
                itPackStore: ItPackStore = MemoryItPackStore(),
                beautyPackStore: BeautyPackStore = MemoryBeautyPackStore(),
                memePackStore: MemePackStore = MemoryMemePackStore(),
                shiftToggleStore: ShiftToggleStore = MemoryShiftToggleStore(),
                shiftHint: ShiftHintPanel? = nil,
                englishNoticeStore: EnglishNoticeStore = MemoryEnglishNoticeStore(),
                englishNotice: EnglishNoticePanel? = nil,
                diagLogStore: DiagLogStore = MemoryDiagLogStore(),
                flagsCounter: @escaping () -> UInt32 = { 0 },
                halfPunctStore: HalfPunctStore = MemoryHalfPunctStore(),
                predictionAsyncStore: PredictionAsyncStore = MemoryPredictionAsyncStore(),
                predRunner: PredRunner = QueuePredRunner()) {
        self.resources = resources
        self.predictionAsyncStore = predictionAsyncStore
        self.predRunner = predRunner
        diag = DiagLog(store: diagLogStore)
        self.flagsCounter = flagsCounter
        self.shiftToggleStore = shiftToggleStore
        shiftToggleOn = shiftToggleStore.shiftToggle ?? false // docs/spec/english-mixed.md §10.1: was true
        shiftTap.side = ShiftTap.Side(stored: shiftToggleStore.shiftSide)
        punctLayout = PunctLayout(stored: layoutStore.punctLayout)
        self.halfPunctStore = halfPunctStore
        halfPunctOn = halfPunctStore.halfPunct ?? false
        halfPunctMask = (halfPunctStore.halfPunctMask ?? CoreEngine.halfPunctDefaultMask) & CoreEngine.halfPunctAllMask
        self.shiftHint = shiftHint
        self.englishNoticeStore = englishNoticeStore
        self.englishNotice = englishNotice
        self.learningDirectory = learningDirectory
        self.dialogs = dialogs
        // Read once: the converted table never changes while the process runs, and the layout
        // switch that rebuilds the engine already blocks.
        punctuation = PunctuationTable.load(from: punctuationTable)
        if punctuation == nil {
            Log.shell.notice("punctuation candidates: system table unavailable, using the built-in list")
        }
        names = PunctuationNames.load(from: punctuationNames)
        if names.isEmpty {
            Log.shell.notice("punctuation names: system table unavailable, candidates show without names")
        }
        self.panel = panel
        self.isSecureInput = isSecureInput
        self.layoutStore = layoutStore
        self.demoteStore = demoteStore
        demoteOn = demoteStore.demote ?? true
        self.predictionStore = predictionStore
        predictionOn = predictionStore.prediction ?? true
        browserFirstSyllableOn = predictionStore.browserFirstSyllable ?? false
        self.abbreviationStore = abbreviationStore
        self.showsAbbreviation = showsAbbreviation
        abbreviationOn = showsAbbreviation && abbreviationStore.abbreviation == true
        self.spacingStore = spacingStore
        spacingOn = spacingStore.spacing == true
        self.englishStore = englishStore
        englishOn = englishStore.english ?? true // docs/spec/english-mixed.md §1.1, §11: on unless the person turned it off (a saved value wins)
        englishOverwriteOn = englishStore.englishOverwrite ?? false // docs/spec/english-mixed.md §10.1: was true
        englishKeyOrderOn = englishStore.englishKeyOrder ?? true // zhen-revert: was false; a saved false stays false
        englishReversalGuardOn = englishStore.englishReversalGuard ?? true
        self.fuzzyStore = fuzzyStore
        fuzzyFlags = (fuzzyStore.fuzzyFlags ?? 0) & CoreEngine.fuzzyAllMask
        tone3On = fuzzyStore.tone3Sandhi ?? true
        self.acgPackStore = acgPackStore
        acgDataDate = Shell.readAcgDataDate(resources.appendingPathComponent("packs/acg.json"))
        self.quotePackStore = quotePackStore
        self.glassTintStore = glassTintStore
        glassTint = glassTintStore.glassTint ?? 0
        self.candidateOrientationStore = candidateOrientationStore
        candidateVertical = candidateOrientationStore.candidateVertical ?? false
        self.rerankStore = rerankStore
        rerankOn = rerankStore.rerank ?? true
        rerankLevel = rerankStore.rerankLevel.flatMap(RerankLevel.init(rawValue:)) ?? .standard
        self.rerankRunner = rerankRunner
        self.packBuilder = packBuilder
        self.profileModeStore = profileModeStore
        profileMode = profileModeStore.profileMode.flatMap(ProfileMode.init(rawValue:)) ?? .auto
        self.appProfileStore = appProfileStore
        appProfiles = AppProfiles.parse(appProfileStore.appProfiles)
        acgPackOn = acgPackStore.acgPack ?? true
        quotePackOn = quotePackStore.quotePack ?? false
        self.itPackStore = itPackStore
        itPackOn = itPackStore.itPack ?? true
        self.beautyPackStore = beautyPackStore
        beautyPackOn = beautyPackStore.beautyPack ?? true
        self.memePackStore = memePackStore
        memePackOn = memePackStore.memePack ?? true
        // The preference is read before the one engine is built (about 240 MB): building first
        // and switching after would build twice.
        mode = layoutStore.layout.flatMap(InputMode.init(rawValue:)) ?? .standard
        build()
        panel.onSelect = { [weak self] i in self?.owner?.candidateSelected(at: i) }
        diag.onClear = { [weak self] in self?.flagsIntervals = [] }
    }

    /// The current layout (the menu's checkmark).
    public var layout: InputMode { mode }

    /// The menu's choice (docs/spec/macos-shell.md §7): the existing switch (commit, rebuild), then the choice is
    /// stored.
    public func selectLayout(_ newMode: InputMode) {
        switchMode(to: newMode)
        layoutStore.layout = newMode.rawValue
        changed()
    }

    /// Set by the app to show the settings window; the menu's 善解設定… calls it.
    public var onOpenSettings: (() -> Void)?
    /// Set by the app (docs/spec/install-and-update.md): the update state the menu and the 關於 page read; `nil` in the tests
    /// that do not set it.
    public var updates: Updates?
    func openSettings() { onOpenSettings?() }

    /// docs/spec/english-mixed.md §10.3: any session's activation, or a keyDown that changes the owner with no activation (right
    /// after the process starts), arms the window while it is still owed. A Shift tap or menu item that changes the owner does not.
    func armEnglishNotice() {
        if englishNotice != nil && englishNoticeStore.pending { englishNoticeArmed = true }
    }

    /// Shows the window if armed and not already on screen. A button or the close button clears the owed flag, hides the window and
    /// (打開設定) opens the settings on the 選字 page.
    func showEnglishNoticeIfArmed(caret: @autoclosure () -> NSRect?) {
        guard englishNoticeArmed, let panel = englishNotice, !panel.isShown else { return }
        englishNoticeArmed = false
        panel.show(caret: caret()) { [weak self] openSettings in
            guard let self else { return }
            self.englishNoticeStore.pending = false
            self.englishNoticeArmed = false   // an activate while it was on screen re-armed it; after a button nothing shows again
            self.englishNotice?.hide()
            if openSettings { self.onOpenCandidateSettings?() }
        }
    }

    /// Any session's deactivation only hides the window; the owed flag and `englishNoticeArmed` stay.
    func hideEnglishNotice() { englishNotice?.hide() }

    /// The menu's switches, for a caller with no session (the settings window): the owner of the
    /// composition, if any, shows the re-ranked snapshot exactly as for the menu; otherwise just the setter.
    func applyDemote(_ on: Bool) {
        if let o = owner { o.applyDemote(on) } else { dropOnFailure(setDemote(on)) }
    }

    func applyPrediction(_ on: Bool) {
        if let o = owner { o.applyPrediction(on) } else { dropOnFailure(setPrediction(on)) }
    }

    func applyAbbreviation(_ on: Bool) {
        if let o = owner { o.applyAbbreviation(on) } else { dropOnFailure(setAbbreviation(on)) }
    }

    func applyEnglish(_ on: Bool) {
        if let o = owner { o.applyEnglish(on) } else { dropOnFailure(setEnglish(on)) }
    }

    func applyFuzzy(_ flags: UInt32) {
        if let o = owner { o.applyFuzzy(flags) } else { dropOnFailure(setFuzzy(flags)) }
    }

    func applyTone3(_ on: Bool) {
        if let o = owner { o.applyTone3(on) } else { dropOnFailure(setTone3(on)) }
    }

    func applyCandidateVertical(_ on: Bool) {
        if let o = owner { o.applyCandidateVertical(on) } else { dropOnFailure(setCandidateVertical(on)) }
    }

    func applyPunctLayout(_ layout: PunctLayout) {
        if let o = owner { o.applyPunctLayout(layout) } else { dropOnFailure(setPunctLayout(layout)) }
    }

    func applyHalfPunct(_ on: Bool) {
        if let o = owner { o.applyHalfPunct(on) } else { dropOnFailure(setHalfPunct(on)) }
    }

    func applyHalfPunctMask(_ mask: UInt32) {
        if let o = owner { o.applyHalfPunctMask(mask) } else { dropOnFailure(setHalfPunctMask(mask)) }
    }

    func applyEnglishOverwrite(_ on: Bool) {
        if let o = owner { o.applyEnglishOverwrite(on) } else { dropOnFailure(setEnglishOverwrite(on)) }
    }

    func applyEnglishKeyOrder(_ on: Bool) {
        if let o = owner { o.applyEnglishKeyOrder(on) } else { dropOnFailure(setEnglishKeyOrder(on)) }
    }

    func applyEnglishReversalGuard(_ on: Bool) {
        if let o = owner { o.applyEnglishReversalGuard(on) } else { dropOnFailure(setEnglishReversalGuard(on)) }
    }

    func applyRerank(_ on: Bool) {
        if let o = owner { o.applyRerank(on) } else { dropOnFailure(setRerank(on)) }
    }

    func applyRerankLevel(_ level: RerankLevel) {
        if let o = owner { o.applyRerankLevel(level) } else { dropOnFailure(setRerankLevel(level)) }
    }

    /// No session to ask: a failed core call is logged and the composition dropped, as `Session.fail` does.
    private func dropOnFailure(_ r: CoreResult?) {
        guard case .failed(let c)? = r else { return }
        Log.shell.error("core call failed, code \(c)")
        discardOrphan()
    }

    /// The clear with its confirmation window (docs/spec/learning.md §10), for the menu and the settings window.
    /// `done` runs after the answer, cleared or not.
    func confirmAndClear(done: (@MainActor () -> Void)? = nil) {
        dialogs.confirmClear { [weak self] clear in
            if clear { self?.clearLearning() }
            done?()
        }
    }

    func changed() { NotificationCenter.default.post(name: Shell.didChangeSettings, object: self) }

    /// The slider value 0...1 (docs/spec/macos-shell.md §8.7); unset is 0. Cached like the other settings.
    public private(set) var glassTint: Double = 0

    public func setGlassTint(_ value: Double) {
        glassTint = value
        glassTintStore.glassTint = value
        panel.setGlassTint(value)  // docs/spec/macos-shell.md §8.7: a panel that is up changes at once
        changed()
    }

    /// The settings window's 切換方式 (docs/spec/macos-shell.md §5.1): stored, posted, then re-applied to the owner of the
    /// composition, if any, so what Enter commits matches the menu's checkmark at once.
    public func setProfileMode(_ m: ProfileMode) {
        profileMode = m
        profileModeStore.profileMode = m.rawValue
        changed()
        reapplyProfileToOwner()
    }

    /// The settings window's remove button: the app goes back to `chatApps`; re-applied like `setProfileMode`.
    public func removeAppProfile(_ bundle: String) {
        appProfiles[bundle] = nil
        appProfileStore.setAppProfiles(AppProfiles.stored(appProfiles))
        changed()
        reapplyProfileToOwner()
    }

    /// docs/spec/macos-shell.md §5.3: no claim, the owner already owns the composition (as the window's other switches go through the owner).
    private func reapplyProfileToOwner() {
        guard let o = owner else { return }
        o.applyProfile(bundle: o.client.bundleIdentifier)
    }

    /// The menu's choice for one app (docs/spec/macos-shell.md §5.3): a value equal to `chatApps`' removes the entry, so the list keeps only the
    /// apps that differ. The caller re-applies the profile and posts the change.
    func setAppProfile(_ bundle: String, _ p: UInt32) {
        appProfiles[bundle] = p == (Shell.chatApps.contains(bundle) ? Shell.chat : Shell.formal) ? nil : p
        appProfileStore.setAppProfiles(AppProfiles.stored(appProfiles))
    }

    /// The menu's choice (sw): stored, and sent to the engine, which recomputes the composition; the
    /// snapshot is for the caller to show (like `setProfile`).
    func setDemote(_ on: Bool) -> CoreResult? {
        demoteOn = on
        demoteStore.demote = on
        defer { changed() }
        return engine?.setDemote(on)
    }

    /// The menu's choice (docs/spec/prediction.md §7): stored, and sent to the engine; the snapshot is for the caller to show.
    func setPrediction(_ on: Bool) -> CoreResult? {
        predictionOn = on
        predictionStore.prediction = on
        defer { changed() }
        return engine?.setPrediction(on)
    }

    /// The settings window's browser switch (docs/spec/prediction.md §9.4): the shell's own switch, nothing goes to the core.
    func setBrowserFirstSyllable(_ on: Bool) {
        browserFirstSyllableOn = on
        predictionStore.browserFirstSyllable = on
        changed()
    }

    /// The settings window's 中英文之間自動加空格 (docs/spec/english-mixed.md §9, §11): the shell's own switch, nothing goes to the core.
    func setSpacing(_ on: Bool) {
        spacingOn = on
        spacingStore.spacing = on
        changed()
    }

    /// The menu's choice (docs/spec/prediction.md §6): stored, and sent to the engine; the snapshot is for the caller to show.
    func setAbbreviation(_ on: Bool) -> CoreResult? {
        guard showsAbbreviation else { return nil }
        abbreviationOn = on
        abbreviationStore.abbreviation = on
        defer { changed() }
        return engine?.setAbbreviation(on)
    }

    /// The menu's choice (docs/spec/english-mixed.md §1.1, §11): stored, and sent to the engine; the snapshot is for the caller to show (turning
    /// it off closes an open English window).
    func setEnglish(_ on: Bool) -> CoreResult? {
        englishOn = on
        englishStore.english = on
        defer { changed() }
        return engine?.setEnglish(on)
    }

    /// The settings window's 模糊輸入 flags (docs/spec/decoder.md §6.1): stored, and sent to the engine, which recomputes the composition
    /// (an accepted syllable keeps decoding whatever the flags are); the snapshot is for the caller to show.
    func setFuzzy(_ flags: UInt32) -> CoreResult? {
        fuzzyFlags = flags & CoreEngine.fuzzyAllMask
        fuzzyStore.fuzzyFlags = fuzzyFlags
        defer { changed() }
        return engine?.setFuzzy(fuzzyFlags)
    }

    /// The settings window's 變調與口語讀音 switch (docs/spec/decoder.md §6.6): stored, and sent to the engine, which recomputes the composition (turned off, the
    /// syllables it accepted are stored as their third tone); the snapshot is for the caller to show.
    func setTone3(_ on: Bool) -> CoreResult? {
        tone3On = on
        fuzzyStore.tone3Sandhi = on
        defer { changed() }
        return engine?.setTone3(on)
    }

    /// The settings window's 重打同一個位置算英文 choice (docs/spec/english-mixed.md §11): stored, and sent to the engine; the snapshot is for the
    /// caller to show (nothing on screen changes: an English run is text).
    func setEnglishOverwrite(_ on: Bool) -> CoreResult? {
        englishOverwriteOn = on
        englishStore.englishOverwrite = on
        defer { changed() }
        return engine?.setEnglishOverwrite(on)
    }

    /// The settings window's 依按鍵順序判斷英文 choice (docs/spec/english-mixed.md §11): stored, and sent to the engine; the snapshot is for the
    /// caller to show (nothing on screen changes).
    func setEnglishKeyOrder(_ on: Bool) -> CoreResult? {
        englishKeyOrderOn = on
        englishStore.englishKeyOrder = on
        defer { changed() }
        return engine?.setEnglishKeyOrder(on)
    }

    /// The settings window's 快打時鍵序顛倒不當英文 choice (docs/spec/english-mixed.md §1.1, §3.2): stored, and sent to the engine; the snapshot is for
    /// the caller to show (nothing on screen changes).
    func setEnglishReversalGuard(_ on: Bool) -> CoreResult? {
        englishReversalGuardOn = on
        englishStore.englishReversalGuard = on
        defer { changed() }
        return engine?.setEnglishReversalGuard(on)
    }

    /// The settings window's choice (docs/spec/macos-shell.md §8.6.1): stored, and sent to the engine, which applies it
    /// to the next window that opens. An open candidate window keeps its orientation; a prediction row on screen is re-rendered
    /// in the snapshot, for the caller to show. In the app only the settings window calls this, and a click there is inferred
    /// (not measured) to commit the composition and hide the panel, so the row case is reachable through the API and the tests
    /// but not observable from the window as shipped.
    func setCandidateVertical(_ on: Bool) -> CoreResult? {
        candidateVertical = on
        candidateOrientationStore.candidateVertical = on
        defer { changed() }
        return engine?.setCandidateVertical(on)
    }

    /// The settings window's 標點排列 (docs/spec/keys-and-composition.md §8.1): stored, and sent to the engine, whose next key reads it. Nothing shown
    /// changes, so the snapshot is not applied.
    func setPunctLayout(_ layout: PunctLayout) -> CoreResult? {
        punctLayout = layout
        layoutStore.punctLayout = layout.rawValue
        defer { changed() }
        return engine?.setPunctLayout(layout.code)
    }

    /// The settings window's 部分符號使用半形 switch (docs/spec/keys-and-composition.md §8.1): stored (keeping `halfPunctMask` untouched),
    /// and sent to the engine (`0` when off), whose next key reads it. Nothing shown changes, so the snapshot is not applied.
    func setHalfPunct(_ on: Bool) -> CoreResult? {
        halfPunctOn = on
        halfPunctStore.halfPunct = on
        defer { changed() }
        return engine?.setHalfPunct(effectiveHalfPunctMask)
    }

    /// The settings window's 自訂半形符號 mask (docs/spec/keys-and-composition.md §8.1): unknown bits stripped, stored, and sent to the engine
    /// while `halfPunctOn` is true (`0` when off). Nothing shown changes, so the snapshot is not applied.
    func setHalfPunctMask(_ mask: UInt32) -> CoreResult? {
        let clean = mask & CoreEngine.halfPunctAllMask
        halfPunctMask = clean
        halfPunctStore.halfPunctMask = clean
        defer { changed() }
        return engine?.setHalfPunct(effectiveHalfPunctMask)
    }

    /// The menu's choice (docs/spec/semantic-rerank.md §8.2): stored, and sent to the engine, which recomputes the composition (off: the n-gram
    /// result at once); the snapshot is for the caller to show. A job waiting for the runner is dropped; one running is not applied.
    func setRerank(_ on: Bool) -> CoreResult? {
        rerankOn = on
        rerankStore.rerank = on
#if SHANJIE_TIMING
        if !on, let dropped = rerankPending { Timing.end(dropped.job.timingSeq, 5) }
#endif
        if !on { rerankPending = nil }
        defer { changed() }
        return engine?.setRerank(on)
    }

    /// The settings window's 強度 (docs/spec/semantic-rerank.md §8.2): stored, and sent to the engine, which recomputes the composition;
    /// the snapshot is for the caller to show (its job uses the new level; one already taken is stale in the core).
    func setRerankLevel(_ level: RerankLevel) -> CoreResult? {
        rerankLevel = level
        rerankStore.rerankLevel = level.rawValue
        defer { changed() }
        guard let engine else { return nil }
        rerankLevelSent.append(level.code)
        return engine.setRerankLevel(level.code)
    }

    /// docs/spec/semantic-rerank.md §8.1: a job taken for `session` from `engine` runs now, or waits if another is running (only the latest waits).
    func enqueueRerank(_ job: RerankJob, session: Session, engine: CoreEngine) {
        rerankTaken += 1
        let pending = PendingRerank(job: job, session: session, engine: engine)
#if SHANJIE_TIMING
        if rerankRunning != nil, let replaced = rerankPending { Timing.end(replaced.job.timingSeq, 3) }
#endif
        if rerankRunning != nil { rerankPending = pending } else { startRerank(pending) }
    }

    private func startRerank(_ p: PendingRerank) {
        let slot = RunningRerank(p)
        rerankRunning = slot
        slot.handle = rerankRunner.run(slot.job) { [weak self, slot] code in
            self?.rerankFinished(slot, code: code)
        }
    }

    /// On the main thread once run returned: from the runner's `done`, or from Enter's bounded wait. Applied only while the switch
    /// is on, the session still owns the composition and the engine is still the current one (weak references compared with ===);
    /// the core's generation check is the second line.
    private func rerankFinished(_ slot: RunningRerank, code: Int32) {
        // A job is finished once. The second call (the main.async one after Enter's wait got the code, or one from an engine
        // rebuilt meanwhile) finds another job or none here and does nothing: no apply, no flag clear, no second start.
        guard rerankRunning === slot else { return }
        // whatever is returned below, the running state is cleared and a waiting job starts.
        defer {
            rerankRunning = nil
            if let next = rerankPending {
                rerankPending = nil
                startRerank(next)
            }
        }
        guard code == 0 else {
#if SHANJIE_TIMING
            Timing.end(slot.job.timingSeq, 6)
#endif
            Log.shell.error("shanjie_rerank_run failed, code \(code)")
            return
        }
#if SHANJIE_TIMING
        if !rerankOn {
            Timing.end(slot.job.timingSeq, 5)
        } else if slot.session.map({ $0 === owner }) != true || slot.engine.map({ $0 === self.engine }) != true {
            Timing.end(slot.job.timingSeq, 4)
        }
#endif
        guard rerankOn, let session = slot.session, session === owner, let engine = slot.engine, engine === self.engine else { return }
        session.applyRerankJob(slot.job, on: engine)
    }

    /// Enter's bounded wait (docs/spec/keys-and-composition.md §7.3): while a job of `session` for the current engine runs or waits, block
    /// the main thread on the runner until it is done and apply it (`rerankFinished`, the same path as the async completion), all
    /// within one deadline of `enterRerankWaitMS` taken now. No nested run loop and no unbounded wait: after the deadline the jobs
    /// are left as they are and Enter commits what is shown. Not when the core would not apply (a selection is open).
    func waitForRerank(session: Session) {
        func mine(_ s: Session?, _ e: CoreEngine?) -> Bool { s === session && e != nil && e === engine }
        func relevant() -> Bool {
            rerankOn && composing && candidateSelected < 0
                && (rerankRunning.map { mine($0.session, $0.engine) } ?? false || rerankPending.map { mine($0.session, $0.engine) } ?? false)
        }
#if SHANJIE_TIMING
        if !relevant() { Timing.enterWait(micros: 0, jobs: 0, timedOut: false) }
#endif
        guard relevant() else { return }
        let deadline = DispatchTime.now() + .milliseconds(enterRerankWaitMS)
#if SHANJIE_TIMING
        let timingStart = Timing.now()
        var timingJobs: UInt64 = 0
        defer { Timing.enterWait(micros: Timing.now() - timingStart, jobs: timingJobs, timedOut: relevant()) }
#endif
        while relevant(), let slot = rerankRunning, let handle = slot.handle, let code = rerankRunner.wait(handle, until: deadline) {
#if SHANJIE_TIMING
            timingJobs += 1
#endif
            rerankFinished(slot, code: code)
        }
    }

    // MARK: the prediction row's jobs (docs/spec/macos-shell.md §14)

    /// A job taken for `session` from `engine` runs now, or waits if another is running (only the latest waits), like `enqueueRerank`.
    func enqueuePred(_ job: PredJob, session: Session, engine: CoreEngine, seq: Int) {
        predTaken += 1
        let pending = PendingPred(job: job, session: session, engine: engine, seq: seq)
        if predRunning != nil { predQueued = pending } else { startPred(pending) }
    }

    private func startPred(_ p: PendingPred) {
        let slot = RunningPred(p)
        predRunning = slot
        predRunner.run(slot.job) { [weak self, slot] code in
            self?.predFinished(slot, code: code)
        }
    }

    /// On the main thread once run returned. Applied only while the session still owns the composition and the engine is still the current one (weak references compared
    /// with ===); the core's generation and owed flag are the second line (code 5).
    private func predFinished(_ slot: RunningPred, code: Int32) {
        guard predRunning === slot else { return }
        defer {
            predRunning = nil
            if let next = predQueued {
                predQueued = nil
                startPred(next)
            }
        }
        guard code == 0 else {
            Log.shell.error("shanjie_pred_run failed, code \(code)")
            return
        }
        guard let session = slot.session, session === owner, let engine = slot.engine, engine === self.engine else { return }
        session.applyPredJob(slot.job, seq: slot.seq, on: engine)
    }

    /// A rebuilt or swapped engine: the one waiting job is the old engine's and goes; one running is not applied (`predFinished` finds another engine).
    private func dropPredJobs() {
        predQueued = nil
        predWaiting = false
        predWaitGen += 1
    }

    /// Whether any job of the prediction row is with the runner or waiting for it (`flicker` is defined on it).
    var predJobComing: Bool { predRunning != nil || predQueued != nil }

    /// An output took a new job: the wait (re)starts for `seq`, with a timer of `predWaitMS`. The previous row stays drawn meanwhile (`Session.apply`).
    func beginPredWait(seq: Int) {
        predWaitGen += 1
        predWaiting = true
        predWaitSeq = seq
        let gen = predWaitGen
        predSchedule(predWaitMS) { [weak self] in self?.predWaitFired(gen) }
    }

    func endPredWait() {
        guard predWaiting else { return }
        predWaiting = false
        predWaitGen += 1
    }

    /// The timer: still the wait it was made for (nothing ended it, no newer job restarted it), so the row is hidden. A later apply that draws it is not a flicker.
    private func predWaitFired(_ gen: Int) {
        guard predWaiting, predWaitGen == gen else { return }
        let hid = rowShown
        let seq = predWaitSeq
        predWaiting = false
        predWaitGen += 1
        guard hid else { return }
        hideCandidates()
        predLog.timeoutHide(seq)
        predLog.row(seq, drawn: false)
    }

    /// The settings switch (docs/spec/lexicon-and-packs.md §4.2; it is not in the menu): the pack is part of the lexicon, so the engine is built again, in the
    /// background (`packsChanged`); the choice is stored at once, the composition is left alone and the new engine takes over when it ends. Same value: nothing happens.
    func setAcgPack(_ on: Bool) {
        guard on != acgPackOn else { return }
        acgPackOn = on
        acgPackStore.acgPack = on
        packsChanged()
        changed()
        Log.shell.debug("word pack switched")
    }

    /// The 經典台詞 switch (docs/spec/lexicon-and-packs.md §7.2, §4.1, §4.2): like `setAcgPack`, the pack is part of the lexicon, so the engine is
    /// built again in the background and takes over when the composition ends; the choice is stored at once. Same value: nothing happens.
    func setQuotePack(_ on: Bool) {
        guard on != quotePackOn else { return }
        quotePackOn = on
        quotePackStore.quotePack = on
        packsChanged()
        changed()
        Log.shell.debug("quote pack switched")
    }

    /// The settings switch (docs/spec/lexicon-and-packs.md §4.2, §4.3): the same as `setAcgPack` for the IT+AI pack.
    func setItPack(_ on: Bool) {
        guard on != itPackOn else { return }
        itPackOn = on
        itPackStore.itPack = on
        packsChanged()
        changed()
        Log.shell.debug("it pack switched")
    }

    /// The settings switch (docs/spec/lexicon-and-packs.md §4.2, §8.3): the same as `setItPack` for the beauty and skincare pack.
    func setBeautyPack(_ on: Bool) {
        guard on != beautyPackOn else { return }
        beautyPackOn = on
        beautyPackStore.beautyPack = on
        packsChanged()
        changed()
        Log.shell.debug("beauty pack switched")
    }

    /// The settings switch (docs/spec/lexicon-and-packs.md §4.2, §9.3): the same as `setBeautyPack` for the meme and livestream slang pack.
    func setMemePack(_ on: Bool) {
        guard on != memePackOn else { return }
        memePackOn = on
        memePackStore.memePack = on
        packsChanged()
        changed()
        Log.shell.debug("meme pack switched")
    }

    /// Whether the core's ASCII state is available, so that it keeps a composition through a switch to English (its `ascii_on()`): the
    /// standard layout and the abbreviation composer off, whatever the English mixing switch says. Without it a switch to English first sends the
    /// composition (docs/spec/keys-and-composition.md §9.2).
    var asciiOn: Bool { mode == .standard && !abbreviationOn }

    /// The settings window's 單按 Shift 切換中英: stored; off clears every app's state and the core's (docs/spec/keys-and-composition.md §9.1). The snapshot is shown by the owner.
    func applyShiftToggle(_ on: Bool) {
        shiftToggleOn = on
        shiftToggleStore.shiftToggle = on
        if !on {
            asciiApps.removeAll()
            shiftTap = ShiftTap(side: shiftTap.side)
            if let o = owner { o.pushAscii(false) } else if engineAscii {
                engineAscii = false
                diag.record(.ascii(bundle: "-", english: false))
                dropOnFailure(engine?.setAscii(false))
            }
        }
        changed()
    }

    /// The settings window's 用哪一側的 Shift (docs/spec/keys-and-composition.md §9.1): stored, and the running `ShiftTap` judges the next release by it.
    func setShiftSide(_ side: ShiftTap.Side) {
        shiftTap.side = side
        shiftToggleStore.shiftSide = side.rawValue
        changed()
    }

    /// Creates the engine for the current mode on this thread, from the files, then loads the LM and the current profile (docs/spec/macos-shell.md §2.1: the first build and a layout change
    /// stay synchronous, as the old engine would read the keys in the old layout). A failure leaves an engine without the LM (still usable) or no engine (every key passes).
    private func build() {
        discardReady()  // a finished build waiting for the composition to end is for the old layout
        engine = nil  // free the old engine first: the layout's build is the only one running
        rerankAvailable = false
        rerankLevels = 0
#if SHANJIE_TIMING
        if let dropped = rerankPending { Timing.end(dropped.job.timingSeq, 4) }
#endif
        rerankPending = nil  // the old engine's; one still running is not applied (its engine is gone)
        dropPredJobs()
        loadedPackMask = 0
        engineRequested = nil
        engineAllLoaded = false
        let result = PackBuild.run(makePlan(shared: nil))
        engineBuilds += result.attempts
        packBuildShared.append(false)
        Shell.log(result.notes)
        guard let e = CoreEngine.adopt(result.takeEngine()) else { return }
        setUp(e, result)
    }

    private func makePlan(shared: SharedParts?) -> PackBuildPlan {
        let counter = engineCounter, free = engineFree
        return PackBuildPlan(
            dataDir: resources.path, packsDir: resources.appendingPathComponent("packs").path, layout: mode.layout, mask: packMask,
            packs: Shell.packTable.map { ($0.bit, $0.file) },
            modelPath: resources.appendingPathComponent("bigram.sjlm").path, tinyPath: resources.appendingPathComponent(Shell.tinyLMFile).path,
            colloquialPath: resources.appendingPathComponent(Shell.colloquialFile).path,
            shared: shared, ops: packBuildOps, counter: counter, engineFree: { counter.freed(); free($0) })
    }

    private static func log(_ notes: [PackBuildNote]) {
        for note in notes {
            switch note {
            case .packsFailed(let code, let kept): Log.shell.error("shanjie_engine_new_packs failed, code \(code); built with packs mask \(kept)")
            case .noPackBuildFailedToo(let code): Log.shell.error("shanjie_engine_new_packs failed, code \(code); the build without packs failed too")
            case .newFailed(let code): Log.shell.error("shanjie_engine_new failed, code \(code)")
            case .loadLMFailed(let code): Log.shell.error("shanjie_engine_load_lm failed, code \(code)")
            case .loadTinyFailed(let code): Log.shell.error("shanjie_engine_load_tinylm failed, code \(code); no rerank")
            case .loadColloquialFailed(let code): Log.shell.error("shanjie_engine_load_colloquial failed, code \(code); rerank without the colloquial term")
            }
        }
    }

    /// Makes `e` (built by `result`) the current engine: what the build loaded, then every setting the shell holds, with the values of now (docs/spec/macos-shell.md §2.1).
    private func setUp(_ e: CoreEngine, _ result: PackBuildResult) {
        loadedPackMask = result.loadedMask
        rerankAvailable = result.tinyLoaded
        engineAllLoaded = result.allLoaded
        engineRequested = (result.requestedMask, result.layout)
        if case .failed(let c) = e.setDemote(demoteOn) {
            Log.shell.error("shanjie_engine_set_demote failed, code \(c)")
        }
        if case .failed(let c) = e.setPrediction(predictionOn) {
            Log.shell.error("shanjie_engine_set_prediction failed, code \(c)")
        }
        // docs/spec/macos-shell.md §14.1: the row in the background, from the diagnostic preference as it reads now (absent means on), every engine: the core starts
        // synchronous. The timing log's switch is read here too, and its first line says which of the three ways this engine computes the row.
        let asyncOn = predictionAsyncStore.predictionAsync ?? true
        predictionAsyncOn = asyncOn
        let asyncCode = e.setPredAsync(asyncOn)
        if asyncCode != 0 {
            predictionAsyncOn = false
            Log.shell.error("shanjie_engine_set_pred_async failed, code \(asyncCode)")
        }
        predLog.configure(enabled: predictionAsyncStore.predictionTimingLog == true, file: predictionAsyncStore.predictionTimingLogFile)
        predLog.mode(!predictionOn ? "off" : predictionAsyncOn ? "background" : "sync")
        // A rebuilt engine (layout, word pack) starts with the core's default, so this is sent every time (docs/spec/prediction.md §6).
        if case .failed(let c) = e.setAbbreviation(abbreviationOn) {
            Log.shell.error("shanjie_engine_set_abbreviation failed, code \(c)")
        }
        // And the English mixing switch, every time: a rebuilt engine (layout, word pack) starts with the core's default, off.
        if case .failed(let c) = e.setEnglish(englishOn) {
            Log.shell.error("shanjie_engine_set_english failed, code \(c)")
        }
        // And the overwrite choice (docs/spec/english-mixed.md §11), every time for the same reason.
        if case .failed(let c) = e.setEnglishOverwrite(englishOverwriteOn) {
            Log.shell.error("shanjie_engine_set_english_overwrite failed, code \(c)")
        }
        // And the ASCII state of the app being served (docs/spec/keys-and-composition.md §9.2): a rebuilt engine starts with it off.
        lastBuiltAscii = engineAscii
        if case .failed(let c) = e.setAscii(engineAscii) {
            Log.shell.error("shanjie_engine_set_ascii failed, code \(c)")
        }
        // And the key-order choice (docs/spec/english-mixed.md §11), every time.
        if case .failed(let c) = e.setEnglishKeyOrder(englishKeyOrderOn) {
            Log.shell.error("shanjie_engine_set_english_key_order failed, code \(c)")
        }
        // And the reversal guard (docs/spec/english-mixed.md §1.1, §3.2), every time.
        if case .failed(let c) = e.setEnglishReversalGuard(englishReversalGuardOn) {
            Log.shell.error("shanjie_engine_set_english_reversal_guard failed, code \(c)")
        }
        // And the 模糊輸入 flags (docs/spec/decoder.md §6.1), every time: the core's default is 0.
        fuzzySent.append(fuzzyFlags)
        if case .failed(let c) = e.setFuzzy(fuzzyFlags) {
            Log.shell.error("shanjie_engine_set_fuzzy failed, code \(c)")
        }
        // And the 變調與口語讀音 switch (docs/spec/decoder.md §6.6), every time.
        tone3Sent.append(tone3On)
        if case .failed(let c) = e.setTone3(tone3On) {
            Log.shell.error("shanjie_engine_set_tone3 failed, code \(c)")
        }
        // Same for the candidate window's orientation (docs/spec/macos-shell.md §8.6.2).
        if case .failed(let c) = e.setCandidateVertical(candidateVertical) {
            Log.shell.error("shanjie_engine_set_candidate_vertical failed, code \(c)")
        }
        // And the punctuation layout (docs/spec/keys-and-composition.md §8.1), every time: the core's default is Apple Zhuyin's.
        if case .failed(let c) = e.setPunctLayout(punctLayout.code) {
            Log.shell.error("shanjie_engine_set_punct_layout failed, code \(c)")
        }
        // And the 27-bit half-width punctuation mask (docs/spec/keys-and-composition.md §8.1), every time: the core's default is 0.
        let halfPunct = effectiveHalfPunctMask
        halfPunctSent.append(halfPunct)
        if case .failed(let c) = e.setHalfPunct(halfPunct) {
            Log.shell.error("shanjie_engine_set_half_punct failed, code \(c)")
        }
        // A rebuilt engine starts with the core's default (off since S7c-2c), and load_tinylm leaves the switch alone: the shell's
        // own value is sent every time, so the core's default never decides.
        rerankSent.append(rerankOn)
        if case .failed(let c) = e.setRerank(rerankOn) {
            Log.shell.error("shanjie_engine_set_rerank failed, code \(c)")
        }
        // Rerank strength (docs/spec/semantic-rerank.md §8.2): after load_tinylm and before `engine = e`, the stored level, every build (the core
        // starts at standard); then what the loaded model offers, for the settings window.
        rerankLevelSent.append(rerankLevel.code)
        if case .failed(let c) = e.setRerankLevel(rerankLevel.code) {
            Log.shell.error("shanjie_engine_set_rerank_level failed, code \(c)")
        }
        rerankLevels = e.rerankLevels()
        if case .failed(let c) = e.setProfile(profile) {
            Log.shell.error("shanjie_engine_set_profile failed, code \(c)")
        }
        // s3e: the system's punctuation candidates; without them the core's built-in list stays.
        if let table = punctuation {
            let code = e.setPunctuation(table)
            if code != 0 { Log.shell.error("punctuation candidates: core rejected the system table, code \(code)") }
        }
        // S4: learning stays off (the core's default) until send() or finish() samples the gate.
        if let dir = learningDirectory {
            let code = e.learningOpen(dir: dir.path)
            learningOpenFailed = code != 0
            if code != 0 { Log.shell.error("shanjie_engine_learning_open failed, code \(code)") }
        }
        engine = e
    }

    // MARK: pack switches (docs/spec/macos-shell.md §2.1, docs/spec/lexicon-and-packs.md §4.1–§4.3)

    /// A pack switch changed `packMask`: a finished build waiting for the composition to end is stale, and an engine is built for the new mask unless one is being built
    /// (then it is built when that one is back) or the current engine was already asked for exactly this.
    private func packsChanged() {
        discardReady()
        reconcile()
    }

    /// Gives a finished build nobody will use to the builder to free (`PackBuilder.dispose`): the main thread never pays for `shanjie_engine_free` here.
    private func discardReady() {
        guard let r = ready else { return }
        ready = nil
        if let e = r.takeEngine() { packBuilder.dispose(consume e) }
    }

    /// Builds the engine for what is wanted now (mask and layout) when the current one was asked for something else and no build is running.
    private func reconcile() {
        guard !buildInFlight else { return }
        if let r = engineRequested, r.mask == packMask, r.layout == mode.layout { return }
        // The shared parts are taken here, on the engine's own thread (a few reference copies); the build owns them from now on.
        var shared: SharedParts?
        if let engine, engineAllLoaded {
            let free = sharedFree
            shared = engine.share(free: free).0
        }
        buildInFlight = true
        let plan = makePlan(shared: shared)
        packBuilder.run({ PackBuild.run(plan) }, done: { [weak self] result in self?.buildDone(result) })
    }

    /// On the main thread, from the builder. A result asked for something other than what is wanted now is dropped (its engine freed by the builder), and the newest wish is built.
    /// A build that made no engine changes nothing: the current engine stays, the stored choices stay, and nothing tries again until the next switch.
    private func buildDone(_ result: PackBuildResult) {
        buildInFlight = false
        engineBuilds += result.attempts
        packBuildShared.append(result.usedShared)
        Shell.log(result.notes)
        guard result.requestedMask == packMask, result.layout == mode.layout else {
            if let e = result.takeEngine() { packBuilder.dispose(consume e) }
            return reconcile()
        }
        guard result.hasEngine else { return }
        ready = result
        installIfReady()
    }

    /// Hops to the main queue so the swap never runs inside the key or menu call that ended the composition.
    private func scheduleInstall() {
        guard ready != nil else { return }
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.installIfReady() } }
    }

    /// The swap: only while the composition is empty and no candidate window or entered prediction row is open (nothing the person is typing is sent for it).
    /// Hide the passive prediction row, free the old engine, send the settings, open the learning file, make the new engine the current one, tell the settings window.
    func installIfReady() {
        guard let result = ready, !composing, candidateSelected < 0 else { return }
        ready = nil
        let start = DispatchTime.now().uptimeNanoseconds
        hideCandidates()
        engine = nil
        rerankAvailable = false
#if SHANJIE_TIMING
        if let dropped = rerankPending { Timing.end(dropped.job.timingSeq, 4) }
#endif
        rerankLevels = 0
        rerankPending = nil
        dropPredJobs()
        guard let e = CoreEngine.adopt(result.takeEngine()) else { return }
        setUp(e, result)
        installNanos.append(DispatchTime.now().uptimeNanoseconds - start)
        changed()
    }

    /// docs/spec/macos-shell.md §2.2: commit the composition to its owner, free the engine, rebuild with the new
    /// layout, reload the LM and the current profile.
    func switchMode(to newMode: InputMode) {
        guard newMode != mode else { return }
        commitThenRebuild { mode = newMode }
        Log.shell.debug("input mode switched")
    }

    /// What a setting that lives in the engine's construction and needs the old engine gone first (the layout) does: commit the
    /// composition to its owner (or drop an orphan), apply the change, build a new engine here and now. A word pack switch does not come through here (`packsChanged`).
    private func commitThenRebuild(_ apply: () -> Void) {
        if composing {
            if let o = owner { o.finish(mode: 0) } else { discardOrphan() }
        }
        apply()
        build()
    }

    func setProfile(_ p: UInt32) -> CoreResult? {
        profile = p
        return engine?.setProfile(p)
    }

    func showCandidates(_ list: [String], selected: Int, columns: Int, first: Int, total: Int, vertical: Int, lineRect: NSRect?,
                        appearance: NSAppearance?) {
        // Only an exact punctuation mark has a name: a word candidate is never a key of the table.
        let notes = list.map { names[$0] }
        shownVertical = vertical
        candidateSelected = selected
        hintShown = false
        rowShown = selected < 0 && !list.isEmpty
        endPredWait()
        panel.show(list, notes: notes, selected: selected, columns: columns, first: first, total: total, vertical: vertical,
                   lineRect: lineRect, appearance: appearance, glassTint: glassTint)
    }

    /// The hint shown while an English run is open (docs/spec/english-mixed.md §4.6).
    static let englishRunHint = "空白：英文斷開"

    /// The hint in the candidate window's place, in the prediction row's orientation. It is not a candidate list, so Page Up /
    /// Down see no vertical window (`verticalOpen` is false for the prediction row).
    func showHint(lineRect: NSRect?, appearance: NSAppearance?) {
        shownVertical = candidateVertical ? VerticalLayout.predictions : 0
        candidateSelected = -1
        hintShown = true
        rowShown = false
        endPredWait()
        panel.showHint(Self.englishRunHint, vertical: shownVertical, lineRect: lineRect, appearance: appearance, glassTint: glassTint)
    }

    func hideCandidates() {
        lineCache = nil
        hintAnchor = nil
        hintShown = false
        shownVertical = 0
        candidateSelected = -1
        rowShown = false
        endPredWait()
        panel.hide()
    }

    /// Discards a composition whose owner is gone; there is no client left to clear.
    func discardOrphan() {
        if case .failed(let c) = engine?.reset(mode: 1) {
            Log.shell.error("shanjie_engine_reset failed, code \(c)")
        }
        composing = false
        hideCandidates()
    }
}

/// One IMK controller's view of the shell: its client. The app's IMKInputController forwards
/// every callback here; tests drive it with fake clients, and releasing a Session is IMK
/// releasing the controller.
@MainActor
public final class Session {
    let shell: Shell
    let client: TextClient
    /// docs/spec/english-mixed.md §9: the character before the cursor as far as this session knows it; `nil` when unknown. Cleared when
    /// a composition may start, read from the client by the key that may start it, set to the last character of every commit,
    /// cleared by a pass-through key, a deactivation and an owner change. In the English state with nothing composed (`asciiSpacing`) a
    /// printable key sets it to its character and any other key clears it. Never logged.
    private var spacingPrev: Character?
    /// docs/spec/prediction.md §9.4: this client's bundle ID as last read by `send` or passed to `applyProfile`; never read
    /// for this rule alone.
    private var bundle: String?
    /// docs/spec/keys-and-composition.md §9.2: the last non-empty bundle ID `activate`, an owner change in `handle` or `toggleAscii` read. Only the key of
    /// the English state falls back to it when a read gives nil; nothing else (profile, learning, menu) uses it.
    private var knownBundle: String?

    public init(shell: Shell, client: TextClient) {
        self.shell = shell
        self.client = client
    }

    /// docs/spec/macos-shell.md §2.2: weak references already read nil here, so an owner that reads nil while the
    /// composition is non-empty means this session (or an earlier owner) is gone: discard.
    isolated deinit {
        if shell.owner == nil && shell.composing { shell.discardOrphan() }
    }

    // MARK: IMK callbacks

    /// Returns whether the key was consumed. `event` is nil when IMK passes nil.
    public func handle(_ event: NSEvent?) -> Bool {
        shell.flagsHandle(event)  // docs/spec/macos-shell.md §13.1: counted before anything can return, with no engine and with the Shift toggle off too
        guard shell.engine != nil else { return false }
        if let event, event.type == .flagsChanged { return handleFlags(event) }
        guard event == nil || event?.type == .keyDown else { return false }
        // docs/spec/english-mixed.md §10.3: the key is handled as usual first; the window (when armed) shows after it.
        defer { shell.showEnglishNoticeIfArmed(caret: currentLineRect()) }
        shell.shiftTap.keyDown(shiftHeld: event?.modifierFlags.contains(.shift) ?? false)  // docs/spec/keys-and-composition.md §9.1: a key between Shift's press and release spoils the tap
        if claim() {
            let bundle = client.bundleIdentifier  // a synchronous IPC: read once for both
            shell.diag.record(.owner(bundle: DiagLog.clean(bundle)))
            applyProfile(bundle: bundle)
            syncAscii(bundle: bundle)
            shell.lastTypingAt = nil  // docs/spec/english-mixed.md §11: an owner change without activateServer counts too
            // docs/spec/english-mixed.md §10.3: for the notice too. Measured in a tart VM (2026-11-05): right after the process
            // starts, the app being typed in gets its keys with no activateServer, so arming only on activate never showed it.
            shell.armEnglishNotice()
        }
        // docs/spec/english-mixed.md §11: the first typing key after the input method was activated shows which mode is on, after the key
        // is handled (so a key that starts a composition anchors the hint to the marked text), only while the toggle is still on.
        // Due after an activation or owner change (nil) or a pause of at least `modeHintIdleSeconds` (docs/spec/keys-and-composition.md §9.4), and only when
        // typing starts (nothing composed: a candidate pick after a long look is not the start of typing).
        var showModeHint = false
        if let event, Self.isTypingKey(event) {
            let now = shell.idleClock()
            let due = shell.lastTypingAt.map { now - $0 >= Shell.modeHintIdleSeconds } ?? true
            shell.lastTypingAt = now
            showModeHint = due && !shell.composing && shell.shiftToggleOn
        }
        defer { if showModeHint { showShiftHint(shell.engineAscii ? "英" : "中") } }
        // docs/spec/keys-and-composition.md §9.2: English state with nothing composed: keys go to the app, not through the core, except the first letter
        // or digit after a Han character when cjk-spacing is on (`asciiSpacing`, docs/spec/english-mixed.md §9).
        // Rule 1o there (docs/spec/keys-and-composition.md §9.2): Option with a key of the main block types the character the key gives without Option, as Apple
        // Zhuyin's half-width mode does (measured 2026-11-20); the shell sends it itself and eats the key.
        if shell.engineAscii && !shell.composing {
            if let event, !event.modifierFlags.contains(.option) { return asciiSpacing(event) }
            guard let event, event.modifierFlags.contains(.option), let key = Self.asciiKey(event), let c = UnicodeScalar(key.ch) else {
                spacingPrev = nil  // an Option key that passes on (Option+Backspace, Option+arrow) may change the text before the cursor
                return false
            }
            // p is the character the shell typed, as after any commit: an app that updates its text late cannot make the next letter read a Han
            // character and get a space.
            spacingPrev = Character(c)
            client.insertText(String(Character(c)), replacementRange: NSRange(location: NSNotFound, length: 0))
            return true
        }
        // The same key with a composition where the core's ASCII state is not available (`asciiOn` false; reached only when the setting or the app changed under an
        // open composition): eaten, nothing typed, the composition stays. Not measured: Apple Zhuyin has no such state.
        if let event, shell.engineAscii, !shell.asciiOn, event.modifierFlags.contains(.option), Self.asciiKey(event) != nil { return true }
        // docs/spec/macos-shell.md §8.6.2: Page Up / Down reach the core only while the vertical window is on screen
        // and no modifier (Shift, Control, Option, Command, Caps Lock) is held; otherwise they are keys outside the tables.
        if let event, shell.verticalOpen, KeyMap.modifiers(event.modifierFlags) == 0, let kind = KeyMap.pageKeys[event.keyCode] {
            return send(ShanjieKey(kind: kind, ch: 0, modifiers: 0))
        }
        guard let event,
              let key = (shell.engineAscii && shell.asciiOn ? Self.asciiKey(event) : nil) ?? KeyMap.translate(keyCode: event.keyCode, flags: event.modifierFlags)
        else {
            // nil, or a key outside the tables: never sent to the core.
            if shell.composing { finish(mode: 0) }
            return false
        }
        // docs/spec/keys-and-composition.md §7.3: after claim/applyProfile/syncAscii (a profile change would stale the job), right before
        // the Enter reaches the core, the shown composition catches up with the rerank that is running for it, within the limit.
        if key.kind == KeyMap.enter { shell.waitForRerank(session: self) }
        return send(key)
    }

    /// docs/spec/keys-and-composition.md §9.2: with a composition open in the English state, a printable key is sent as the character the keyboard
    /// layout made of it (`event.characters`: Shift+1 is `!`), with no modifier bits. With Option held (rule 1o, docs/spec/keys-and-composition.md §9.2), for the keys
    /// of the main block (`KeyMap.ansi`), the character is the one the layout gives with Shift alone applied (`characters(byApplyingModifiers:)` with
    /// the event's Shift bit: Option+Shift+; is `:`). Not `charactersIgnoringModifiers`: measured in a VM with HID-level events (2026-11-21), with Option and
    /// Shift held it carries no Shift either (`;`). `nil` for anything else (Control, Command and Caps Lock keys, Option with any other key, a non-ASCII or multi-character
    /// result, the space bar): those take the usual table.
    static func asciiKey(_ event: NSEvent) -> ShanjieKey? {
        let flags = event.modifierFlags
        let option = flags.contains(.option)
        guard flags.isDisjoint(with: [.control, .command, .capsLock]), !option || KeyMap.ansi[event.keyCode] != nil,
              let chars = option ? event.characters(byApplyingModifiers: flags.intersection(.shift)) : event.characters, chars.unicodeScalars.count == 1, let c = chars.unicodeScalars.first,
              (0x21...0x7E).contains(c.value) else { return nil }
        return ShanjieKey(kind: KeyMap.char, ch: c.value, modifiers: 0)
    }

    /// docs/spec/english-mixed.md §9 (英數狀態): a key in the English state with nothing composed and no Option. With 中英文之間自動加空格 on, a letter or
    /// digit typed right after a Han character goes in as " " + the character, inserted by the shell (the key is eaten); every other key passes on
    /// as before. p: known and not Han -> used as is (no read, so a run of English typed fast in an app that updates its text late gets one space);
    /// unknown or Han -> read again from the client (a click may have moved the cursor), unless learning is paused. A printable key that passes on
    /// sets p to its character; any other key makes p unknown. Terminals and code editors with a Vim mode (`CJKSpacing.asciiExcluded`) always pass on,
    /// as does a client whose bundle ID reads nil or empty (learning is paused for it, so p could never be read). Off: nothing changes.
    private func asciiSpacing(_ event: NSEvent) -> Bool {
        guard shell.spacingOn else { return false }
        guard let key = Self.asciiKey(event), let scalar = UnicodeScalar(key.ch) else { spacingPrev = nil; return false }
        guard let bundle = client.bundleIdentifier, !bundle.isEmpty, !CJKSpacing.asciiExcluded(bundle) else { spacingPrev = nil; return false }
        let c = Character(scalar)
        var p = spacingPrev
        if p.map(CJKSpacing.isHan) ?? true {
            p = shell.learningPause(bundle: bundle) != nil ? nil : leftContext(bundle: bundle).last
        }
        spacingPrev = c
        let text = CJKSpacing.apply(previous: p, text: String(c))
        guard text.count > 1 else { return false }
        client.insertText(text, replacementRange: NSRange(location: NSNotFound, length: 0))
        return true
    }

    /// docs/spec/keys-and-composition.md §9.1: a `flagsChanged` event is never consumed (the app sees Shift as always); a lone tap switches.
    private func handleFlags(_ event: NSEvent) -> Bool {
        guard shell.shiftToggleOn else { return false }
        let flags = event.modifierFlags
        let others = !flags.isDisjoint(with: [.control, .option, .command, .function])
        // The state of this Shift key from the flags: the device bits (NX_DEVICELSHIFTKEYMASK 0x2, NX_DEVICERSHIFTKEYMASK 0x4), or the
        // generic bit for an event that carries none.
        let raw = flags.rawValue
        let generic = flags.contains(.shift)
        let hasDevice = raw & 0x6 != 0
        let leftDown = hasDevice ? raw & 0x2 != 0 : generic && event.keyCode == 56
        let rightDown = hasDevice ? raw & 0x4 != 0 : generic && event.keyCode == 60
        let outcome = shell.shiftTap.event(keyCode: event.keyCode, leftDown: leftDown, rightDown: rightDown, others: others,
                                           capsLock: flags.contains(.capsLock), now: event.timestamp, processedAt: shell.uptime(),
                                           mouseAgo: shell.mouseAgo)
        // docs/spec/macos-shell.md §13.1: never during secure input (each Shift would tell how many characters of a password needed it).
        if let outcome, shell.diag.enabled, !shell.isSecureInput() {
            shell.diag.record(.shift(right: event.keyCode == 60, outcome: outcome))
        }
        if outcome == .toggled { toggleAscii() }
        return false
    }

    /// docs/spec/keys-and-composition.md §9.2: this app goes to English or back to Chinese. Where the core's ASCII state is not available (`asciiOn` false: Eten,
    /// the abbreviation composer) the composition is sent first, without its unfinished syllable (reset mode 2). The hint shows which one
    /// (docs/spec/keys-and-composition.md §9.4).
    private func toggleAscii() {
        let bundle = client.bundleIdentifier  // a synchronous IPC: read once
        if claim() {
            shell.diag.record(.owner(bundle: DiagLog.clean(bundle)))
            applyProfile(bundle: bundle)
        }
        let app = asciiApp(bundle)
        let on = !shell.asciiApps.contains(app)
        if on && shell.composing && !shell.asciiOn { finish(mode: 2) }
        if on { shell.asciiApps.insert(app) } else { shell.asciiApps.remove(app) }
        pushAscii(on)
        shell.lastTypingAt = shell.idleClock()  // docs/spec/english-mixed.md §11: this hint already shows the mode
        let shown = showShiftHint(on ? "英" : "中")
        shell.diag.record(.toggle(bundle: DiagLog.clean(bundle), english: on, hintShown: shown))
    }

    /// docs/spec/english-mixed.md §11: a key that types: what `asciiKey` takes without Option (no Control, Option, Command or Caps Lock, one character
    /// `!` to `~`; arrow and function keys carry private-use characters, so they do not count), or a plain space.
    static func isTypingKey(_ event: NSEvent) -> Bool {
        let flags = event.modifierFlags
        return !flags.contains(.option) && asciiKey(event) != nil || (event.characters == " " && flags.isDisjoint(with: [.control, .option, .command]))
    }

    /// Hands the state of the app being typed into to the core (activate, owner change, switch, setting off).
    func syncAscii(bundle: String?) {
        // The key first: `&&` would skip it while the toggle is off, and a session activated then would never learn its `knownBundle`.
        let app = asciiApp(bundle)
        pushAscii(shell.shiftToggleOn && shell.asciiApps.contains(app))
    }

    /// docs/spec/keys-and-composition.md §9.2: the `asciiApps` key for a bundle ID as the caller read it. A nil or empty read (a controller whose client
    /// cannot answer just now) takes this session's `knownBundle`, so a toggle does not land on the shared `""` entry; `""` only for a session
    /// that never read one (docs/spec/keys-and-composition.md §9.2).
    private func asciiApp(_ bundle: String?) -> String {
        if let bundle, !bundle.isEmpty {
            knownBundle = bundle
            return bundle
        }
        return knownBundle ?? ""
    }

    func pushAscii(_ on: Bool) {
        guard on != shell.engineAscii, let engine = shell.engine else { return }
        shell.engineAscii = on
        shell.diag.record(.ascii(bundle: DiagLog.clean(knownBundle), english: on))
        switch engine.setAscii(on) {
        case .ok(let o): apply(o)
        case .failed(let c): _ = fail(c)
        }
    }

    /// docs/spec/keys-and-composition.md §9.4: the hint above the cursor line: the marked text's rectangle while composing, the insertion point's otherwise. No
    /// rectangle, no hint (not the screen corner, not the last place). Returns whether it was shown (docs/spec/macos-shell.md §13.1).
    @discardableResult
    private func showShiftHint(_ text: String) -> Bool {
        guard let panel = shell.shiftHint else { return false }
        guard let rect = currentLineRect() else { return false }
        panel.show(text, lineRect: rect, appearance: client.appearance, glassTint: shell.glassTint)
        return true
    }

    /// The marked text's rectangle while composing, the insertion point's otherwise; `nil` when the client gives none.
    private func currentLineRect() -> NSRect? {
        shell.composing ? client.lineRect(cursor: shell.composingCursor) : client.caretRect()
    }

    /// docs/spec/macos-shell.md §2.2 order: ownership first, then the profile for this client's app.
    public func activate() {
        let claimed = claim()
        let bundle = client.bundleIdentifier
        if claimed { shell.diag.record(.owner(bundle: DiagLog.clean(bundle))) }
        applyProfile(bundle: bundle)
        syncAscii(bundle: bundle)
        shell.diag.record(.activate(bundle: DiagLog.clean(bundle), owner: shell.owner === self, english: shell.engineAscii))
        shell.flagsBegin(self)
        shell.lastTypingAt = nil  // docs/spec/english-mixed.md §11: the next typing key shows the mode (only while the toggle is on)
        shell.armEnglishNotice()  // docs/spec/english-mixed.md §10.3
    }

    /// Only the owner acts; a late call from any other controller does nothing at all.
    public func deactivate() {
        spacingPrev = nil
        shell.hideEnglishNotice()  // docs/spec/english-mixed.md §10.3: any deactivate, owner or not, only hides the window
        // docs/spec/macos-shell.md §13.1: no bundle read here; the one this session last read.
        let left = DiagLog.Event.deactivate(bundle: DiagLog.clean(bundle), owner: shell.owner === self, english: shell.engineAscii)
        // `flags` right after the deactivate line, at the same moment and with the same bundle; any session, owner or not.
        if let delivery = shell.flagsEnd(self) {
            shell.diag.record(left, .flags(bundle: DiagLog.clean(bundle), delivery: delivery))
        } else {
            shell.diag.record(left)
        }
        guard shell.owner === self else { return }
        // Never send the composition into a field that has just turned secure.
        if shell.composing { finish(mode: shell.isSecureInput() ? 1 : 0) }
        shell.hideCandidates()
    }

    public func commitComposition() {
        guard shell.owner === self else { return }
        if shell.composing { finish(mode: 0) }
        shell.hideCandidates()
    }

    /// A mouse click on a candidate (docs/spec/macos-shell.md §8.1): `i` is its position in the output the panel
    /// shows. The core picks it through the same path as Enter and checks the range (code 2 leaves
    /// everything as it was); the learning gate is sampled first, as for a key.
    /// Returns whether a pick was sent to the core (false: not the owner, or the hint is what the panel shows).
    @discardableResult
    public func candidateSelected(at i: Int) -> Bool {
        // The hint is on the panel, not a list: a click on it picks nothing and never reaches the core.
        guard shell.owner === self, let engine = shell.engine, !shell.hintShown else { return false }
        // docs/spec/macos-shell.md §14.3: while the row on screen is the previous one, waiting for its job, a click on it picks nothing (the row it shows is not the engine's).
        if shell.predWaiting && shell.rowShown { return true }
        applyLearningGate(engine)
        switch engine.pick(UInt32(truncatingIfNeeded: i)) {
        case .ok(let o): apply(o)
        case .failed(2): Log.shell.error("core call failed, code 2")
        case .failed(let c): _ = fail(c)
        }
        return true
    }

    /// The input method menu (docs/spec/macos-shell.md §7).
    public var layout: InputMode { shell.layout }
    public func selectLayout(_ m: InputMode) { shell.selectLayout(m) }

    // MARK: internals

    /// docs/spec/macos-shell.md §2.2: a composition owned by another session goes back to that session's client if it
    /// is still alive, else it is discarded; then this session becomes the owner. Returns whether
    /// the owner changed.
    @discardableResult
    func claim() -> Bool {
        guard shell.owner !== self else { return false }
        if shell.composing {
            if let previous = shell.owner { previous.finish(mode: 0) } else { shell.discardOrphan() }
        }
        shell.owner?.spacingPrev = nil
        spacingPrev = nil
        shell.owner = self
        return true
    }

    /// The menu's demotion switch: the core recomputes the composition and the snapshot is shown, if this
    /// session owns the composition (a toggle mid-composition visibly re-ranks).
    func applyDemote(_ on: Bool) {
        switch shell.setDemote(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The menu's prediction switch: the snapshot is shown, if this session owns the composition.
    func applyPrediction(_ on: Bool) {
        switch shell.setPrediction(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The menu's 中英混打 switch: the snapshot is shown, if this session owns the composition.
    func applyEnglish(_ on: Bool) {
        switch shell.setEnglish(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The settings window's 重打同一個位置算英文 choice: the snapshot is shown, if this session owns the composition.
    func applyEnglishOverwrite(_ on: Bool) {
        switch shell.setEnglishOverwrite(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The settings window's 依按鍵順序判斷英文 choice: the snapshot is shown, if this session owns the composition (it is what was on screen).
    func applyEnglishKeyOrder(_ on: Bool) {
        switch shell.setEnglishKeyOrder(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The settings window's 快打時鍵序顛倒不當英文 choice: the snapshot is shown, if this session owns the composition.
    func applyEnglishReversalGuard(_ on: Bool) {
        switch shell.setEnglishReversalGuard(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The menu's abbreviation switch: the snapshot is shown, if this session owns the composition.
    func applyAbbreviation(_ on: Bool) {
        switch shell.setAbbreviation(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The settings window's 模糊輸入 flags: the snapshot is shown, if this session owns the composition.
    func applyFuzzy(_ flags: UInt32) {
        switch shell.setFuzzy(flags) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The settings window's 變調與口語讀音 switch: the snapshot is shown, if this session owns the composition.
    func applyTone3(_ on: Bool) {
        switch shell.setTone3(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The orientation setting: the snapshot is shown, if this session owns the composition, but only when its `vertical` value
    /// differs from what the panel shows, i.e. a prediction row that turns (docs/spec/macos-shell.md §8.6.4). An open
    /// candidate window keeps its orientation and nothing is on screen otherwise, so those outputs are not applied again: a
    /// horizontal composition sees no client or panel call at all. The row case is reachable only through the API and the
    /// tests: the setting is only in the settings window, where a click is inferred (not measured) to commit the composition
    /// and hide the panel first.
    func applyCandidateVertical(_ on: Bool) {
        switch shell.setCandidateVertical(on) {
        case .ok(let o)? where shell.owner === self && o.vertical != shell.shownVertical: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// 標點排列: nothing shown changes, so only a failure is handled.
    func applyPunctLayout(_ layout: PunctLayout) {
        if case .failed(let c)? = shell.setPunctLayout(layout) { _ = fail(c) }
    }

    /// 部分符號使用半形: nothing shown changes, so only a failure is handled.
    func applyHalfPunct(_ on: Bool) {
        if case .failed(let c)? = shell.setHalfPunct(on) { _ = fail(c) }
    }

    func applyHalfPunctMask(_ mask: UInt32) {
        if case .failed(let c)? = shell.setHalfPunctMask(mask) { _ = fail(c) }
    }

    /// The menu's 語意校正 switch: the snapshot is shown, if this session owns the composition.
    func applyRerank(_ on: Bool) {
        switch shell.setRerank(on) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// The settings window's 強度: the snapshot is shown, if this session owns the composition.
    func applyRerankLevel(_ level: RerankLevel) {
        switch shell.setRerankLevel(level) {
        case .ok(let o)? where shell.owner === self: apply(o)
        case .failed(let c)?: _ = fail(c)
        default: break
        }
    }

    /// docs/spec/semantic-rerank.md §8.1: a finished job, for the engine it was taken from (the shell checked that it is current). 0 shows the
    /// snapshot like any output; 5 changes nothing; anything else (4: the engine has reset itself) is handled like a failed key.
    func applyRerankJob(_ job: RerankJob, on engine: CoreEngine) {
#if SHANJIE_TIMING
        let timingSaved = Timing.beginApply()
        defer { Timing.endApply(job.timingSeq, timingSaved) }
#endif
        switch shell.rerankApply(job, engine) {
        case .ok(let o): apply(o)
        case .failed(let c) where c == SHANJIE_NO_CHANGE: break
        case .failed(let c): _ = fail(c)
        }
    }

    /// docs/spec/macos-shell.md §14.2: a finished job of the prediction row, for the engine it was taken from (the shell checked that it is current). 0 shows the
    /// snapshot (the row) like any output, for the key `seq` the job belongs to; 5 changes nothing and does not end the wait (what is on screen is decided by the call
    /// that made the job stale); anything else (4: the engine has reset itself) is handled like a failed key.
    func applyPredJob(_ job: PredJob, seq: Int, on engine: CoreEngine) {
        switch shell.predApply(job, engine) {
        case .ok(let o):
            apply(o, seq: seq)
            // The output hid the row while this job was still coming, and the job brings it back: the flicker of docs/spec/macos-shell.md §14.5.
            if shell.flickerArmed, shell.rowShown {
                shell.predLog.flicker(seq)
                shell.flickerArmed = false
            }
        case .failed(let c) where c == SHANJIE_NO_CHANGE: break
        case .failed(let c): _ = fail(c)
        }
    }

    private enum PredTake { case none, took, failed }

    /// docs/spec/macos-shell.md §14.2: the job the output just applied left, if any (only with the background mode on), goes to the prediction runner. A non-zero take
    /// is handled like apply's 4.
    private func takePred(seq: Int) -> PredTake {
        guard shell.predictionAsyncOn, let engine = shell.engine else { return .none }
        let (job, code) = shell.predTake(engine, shell.predFree)
        if code != 0 {
            _ = fail(code)
            return .failed
        }
        guard let job else { return .none }
        shell.enqueuePred(job, session: self, engine: engine, seq: seq)
        return .took
    }

    /// docs/spec/semantic-rerank.md §8.1: the job the output just applied left, if any, goes to the shell's runner. A non-zero take is handled like
    /// apply's 4: composition and panel cleared, only the code logged.
    private func takeRerank() {
        guard let engine = shell.engine else { return }
        let (job, code) = shell.rerankTake(engine, shell.rerankFree)
        if code != 0 {
            _ = fail(code)
        } else if let job {
#if SHANJIE_TIMING
            job.timingSeq = Timing.took()
#endif
            shell.enqueueRerank(job, session: self, engine: engine)
        }
    }

    /// The menu's 這個 App 用聊天設定 (docs/spec/macos-shell.md §5.3): the opposite of this client's profile is stored for its
    /// app, then it is re-applied in `activate()`'s order: `claim()` first sends another session's composition back to its
    /// own client, so `applyProfile` recomputes only this session's profile. The bundle ID is read once (a
    /// synchronous IPC) and passed on. Nothing to store without a bundle ID, and the item is greyed outside `auto`.
    func toggleAppChat() {
        guard let bundle = client.bundleIdentifier, !bundle.isEmpty, shell.profileMode == .auto else { return }
        shell.setAppProfile(bundle, profile(for: bundle) == Shell.chat ? Shell.formal : Shell.chat)
        if claim() { shell.diag.record(.owner(bundle: DiagLog.clean(bundle))) }
        applyProfile(bundle: bundle)
        shell.changed()
    }

    /// The profile `bundle` (this client's, read by the caller) gets now (docs/spec/macos-shell.md §5.1).
    func profile(for bundle: String?) -> UInt32 {
        Shell.profile(bundle: bundle, mode: shell.profileMode, overrides: shell.appProfiles)
    }

    /// The profile for this client's app, `bundle` being its bundle ID as the caller read it. No owner check: callers claim
    /// first (`activate`, `handle`, `toggleAppChat`) or are the owner (`Shell.reapplyProfileToOwner`).
    fileprivate func applyProfile(bundle: String?) {
        self.bundle = bundle
        switch shell.setProfile(profile(for: bundle)) {
        case .ok(let o)?: apply(o)
        case .failed(let c)?: _ = fail(c)
        case nil: break
        }
    }

    /// The single place a key reaches the core.
    func send(_ key: ShanjieKey) -> Bool {
#if SHANJIE_TIMING
        let timingKey = Timing.keyBegin()
        defer { Timing.keyEnd(timingKey) }
#endif
        guard let engine = shell.engine else { return false }
        let predSeq = shell.predLog.key()  // docs/spec/macos-shell.md §14.5: the key's number and the moment it reached the core
        shell.flickerArmed = false
        let bundle = client.bundleIdentifier  // a synchronous IPC: read once, for the gate and the left context's terminal check
        self.bundle = bundle
        let paused = applyLearningGate(engine, bundle: bundle)
        // docs/spec/keys-and-composition.md §9.2: once per composition, before the key that may start it and so before its
        // first setMarkedText. Only a character key without Control, Option, Command or Caps Lock
        // can start one, so pass-through keys outside a composition never read the client.
        // docs/spec/english-mixed.md §9: p starts as unknown for every key that may start a composition, modifiers or not, and is
        // taken from the same read.
        if !shell.composing {
            spacingPrev = nil
            if key.kind == KeyMap.char && key.modifiers & ~1 == 0 {
                let read = paused ? nil : leftContext(bundle: bundle)
                spacingPrev = read?.last
                let code = engine.setLeftContext(read?.text)
                if code != 0 { Log.shell.error("shanjie_engine_set_left_context failed, code \(code)") }
            }
        }
        switch engine.key(key) {
        case .ok(let o):
            // handled 0 with nothing to commit is a pure pass-through (docs/spec/keys-and-composition.md §4.1 rules 1 and 22): the
            // core's state is unchanged, so the client is not touched either. The app inserts or moves
            // the cursor by itself then, so p is unknown (docs/spec/english-mixed.md §9).
            if o.handled || !o.commit.isEmpty { apply(o, seq: predSeq) }
            if shell.predLog.enabled, let n = engine.predCatchUps() { shell.predLog.catchUps(predSeq, n) }
            if !o.handled { spacingPrev = nil }
            return o.handled
        case .failed(let c):
            return fail(c)
        }
    }

    /// reset mode 0 commits to this session's client, 1 discards, 2 commits without the unfinished syllable; either way the client's marked
    /// text and the panel are cleared.
    func finish(mode: UInt32) {
        guard let engine = shell.engine else { return }
        applyLearningGate(engine)
        switch engine.reset(mode: mode) {
        case .ok(let o): apply(o)
        case .failed(let c): _ = fail(c)
        }
    }

    /// docs/spec/macos-shell.md §4: commit first, then the preedit (single underline with a thick one over the open English run, caret at
    /// cursor_utf16), then the candidates.
    private func apply(_ o: CoreOutput, seq: Int? = nil) {
#if SHANJIE_TIMING
        Timing.applyHit(0)
#endif
        let seq = seq ?? shell.predLog.seq
        shell.composingCursor = Int(o.cursorUTF16)
        if !o.commit.isEmpty {
            var text = o.commit
            if shell.spacingOn {
                text = CJKSpacing.apply(previous: spacingPrev, text: text)
            }
            spacingPrev = text.last
            client.insertText(text, replacementRange: NSRange(location: NSNotFound, length: 0))
        }
        if !o.preedit.isEmpty {
            // docs/spec/macos-shell.md §4: an unchanged composition (Tab into the prediction row) is not sent again. Chromium hands the key
            // to the page before the composition, so a page that moves focus on the key would get the text a second time.
            let marked = Marked(text: o.preedit, cursor: o.cursorUTF16, runStart: o.englishRunStart, runLength: o.englishRunLength)
            if marked != sentMarked || !o.commit.isEmpty {
                client.setMarkedText(Self.marked(o), selectionRange: NSRange(location: o.cursorUTF16, length: 0))
#if SHANJIE_TIMING
                Timing.marked()
#endif
                sentMarked = marked
            }
        } else if shell.composing {
            clearMarkedText()
        }
        shell.composing = !o.preedit.isEmpty
        shell.predLog.marked(seq)
        // docs/spec/macos-shell.md §14.2: the job this output left (the row is owed: the output carries none) goes to the prediction runner before the panel is
        // decided, because the decision depends on whether one is coming.
        let took = takePred(seq: seq)
        if took == .failed { return }
        // docs/spec/english-mixed.md §4.6: an open English run has no candidates, so the hint takes the window's place.
        let hint = o.candidates.isEmpty && o.englishRunLength > 0
        // docs/spec/macos-shell.md §14.3: waiting for a row, an output without one leaves the previous row drawn (inert) when it took a new job, and when it took none
        // but the core still owes the row (a key it ate, a setting that changes the look): the job in hand applies later and draws the row. Anything else decides
        // the panel as ever (an output with a row, a window or a hint; nothing owed any more).
        let rowless = o.candidates.isEmpty && !hint
        let keeps = rowless && (took == .took ? shell.rowShown : shell.predWaiting && shell.engine?.predPending() == true)
        if keeps {
            // the row on screen stays
        } else if rowless || hidesFirstSyllableRow(o) {
            let hadRow = shell.rowShown, waiting = shell.predWaiting
            shell.hideCandidates()
            if hadRow {
                shell.predLog.row(seq, drawn: false)
                if waiting && shell.predJobComing { shell.flickerArmed = true }
            }
        } else {
            let cursor = Int(o.cursorUTF16)
            if hint {
                // Anchored at the run's start, asked once per run (the cursor moves a letter per key; the start does not).
                let start = o.englishRunStart
                let rect: NSRect?
                if let a = shell.hintAnchor, a.start == start {
                    rect = a.rect
                } else {
                    rect = client.lineRect(cursor: start)
                    shell.hintAnchor = (start, rect)
                }
                shell.showHint(lineRect: rect, appearance: client.appearance)
            } else {
                shell.hintAnchor = nil
                let rect: NSRect?
                if let c = shell.lineCache, c.preedit == o.preedit, c.cursor == cursor {
                    rect = c.rect
                } else {
                    rect = client.lineRect(cursor: cursor)
                    shell.lineCache = (o.preedit, cursor, rect)
                }
                shell.showCandidates(o.candidates, selected: o.selected, columns: o.columns, first: o.first, total: o.total,
                                     vertical: o.vertical, lineRect: rect, appearance: client.appearance)
                if shell.rowShown { shell.predLog.row(seq, drawn: true) }
            }
        }
        if took == .took { shell.beginPredWait(seq: seq) }
        takeRerank()
    }

    /// docs/spec/prediction.md §9.2, §9.4: a passive prediction row for the first syllable, in a browser, is not shown.
    private func hidesFirstSyllableRow(_ o: CoreOutput) -> Bool {
        o.selected == -1 && !o.candidates.isEmpty && shell.browserFirstSyllableOn && !shell.abbreviationOn
            && bundle.map(Shell.browserApps.contains) == true && Shell.singleSyllable(o.preedit)
    }

    /// docs/spec/macos-shell.md §4 and docs/spec/english-mixed.md §4.6: the preedit with a single underline, and a thick one over the open English run
    /// (clamped to the text, so a wrong range from the core can never throw).
    static func marked(_ o: CoreOutput) -> NSAttributedString {
        let text = NSMutableAttributedString(
            string: o.preedit, attributes: [.underlineStyle: NSUnderlineStyle.single.rawValue])
        let run = NSRange(location: o.englishRunStart, length: o.englishRunLength)
        let range = NSIntersectionRange(run, NSRange(location: 0, length: text.length))
        if range.length > 0 {
            text.addAttribute(.underlineStyle, value: NSUnderlineStyle.thick.rawValue, range: range)
        }
        return text
    }

    /// docs/spec/macos-shell.md §4, non-zero return code: the core discards its composition too (reset mode 1; it
    /// does so by itself only on code 4), then the marked text and the panel are cleared and the
    /// key passes. Nothing but the code is recorded.
    private func fail(_ code: Int32) -> Bool {
#if SHANJIE_TIMING
        Timing.applyHit(2)
#endif
        Log.shell.error("core call failed, code \(code)")
        if case .failed(let c)? = shell.engine?.reset(mode: 1) {
            Log.shell.error("shanjie_engine_reset failed, code \(c)")
        }
        clearMarkedText()
        shell.composing = false
        shell.hideCandidates()
        return false
    }

    private func clearMarkedText() {
        client.setMarkedText(NSAttributedString(string: ""), selectionRange: NSRange(location: 0, length: 0))
        sentMarked = nil
#if SHANJIE_TIMING
        Timing.marked()
#endif
    }

    /// docs/spec/macos-shell.md §4: the marked text this session last sent to its client (nil after clearing it).
    private struct Marked: Equatable { let text: String; let cursor: Int; let runStart: Int; let runLength: Int }
    private var sentMarked: Marked?
}
