import AppKit
import XCTest
@testable import ShanjieKit

/// docs/spec/macos-shell.md §14: the prediction row computed in the background, with the real core and the real n-gram model in a chat app. The runner and the wait timer
/// are held by the test. The definitions of the two events the timing log counts are those of docs/contracts/pred-latency-2.md §3 item 6: a timeout hide is the wait's 100 ms
/// ending with the row hidden (a later apply that draws it again is still one timeout hide, not a flicker); a flicker is a row hidden by an output that took no new job while
/// its job was still coming, which that job then draws again. The shell's rule makes the second impossible, and the tests assert it is zero.
@MainActor
final class PredictionAsyncTests: XCTestCase {
    static let chatApp = "com.apple.MobileSMS"
    private var resources: URL!

    override func setUp() async throws {
        resources = try XCTUnwrap(TestData.resources())
    }

    private struct Rig {
        var shell: Shell
        var c: Controller
        var runner: HeldPredRunner
        var timers: HeldTimers
    }

    /// `async`: the stored preference (`nil`: absent, which is on); `log`: the timing log's switch.
    private func rig(async: Bool? = true, log: Bool = true) -> Rig {
        let runner = HeldPredRunner(), timers = HeldTimers()
        let shell = Shell(resources: resources, panel: FakePanel(), isSecureInput: { false }, layoutStore: MemoryLayoutStore(),
                          learningDirectory: nil, dialogs: FakeDialogs(), demoteStore: MemoryDemoteStore(), predictionStore: MemoryPredictionStore(),
                          abbreviationStore: MemoryAbbreviationStore(), englishStore: MemoryEnglishStore(overwrite: true), acgPackStore: MemoryAcgPackStore(),
                          quotePackStore: MemoryQuotePackStore(), glassTintStore: MemoryGlassTintStore(),
                          candidateOrientationStore: MemoryCandidateOrientationStore(), rerankStore: MemoryRerankStore(false), rerankRunner: HeldRerankRunner(),
                          profileModeStore: MemoryProfileModeStore(), appProfileStore: MemoryAppProfileStore(), spacingStore: MemorySpacingStore(),
                          predictionAsyncStore: MemoryPredictionAsyncStore(async, timingLog: log), predRunner: runner)
        XCTAssertNotNil(shell.engine)
        shell.predSchedule = { ms, fire in timers.schedule(ms, fire) }
        let c = Controller(shell, bundle: Self.chatApp)
        c.session.activate()
        return Rig(shell: shell, c: c, runner: runner, timers: timers)
    }

    /// ㄋㄧˇ typed and its job done: a passive row is on the panel.
    private func withRow(_ r: Rig, file: StaticString = #filePath, line: UInt = #line) {
        r.c.type("su3")
        r.runner.drain()
        XCTAssertTrue(r.shell.rowShown && r.c.panel.visible && !r.c.panel.items.isEmpty && r.c.panel.selected == -1, "premise: a passive row is shown", file: file, line: line)
        XCTAssertFalse(r.shell.predWaiting, "premise: nothing is awaited", file: file, line: line)
    }

    // MARK: the preference and the queue

    /// docs/spec/macos-shell.md §14.1: absent means on, a stored false is off, and it is read when an engine is built.
    func testThePreferenceIsReadWhenTheEngineIsBuiltAndAbsentMeansOn() {
        XCTAssertTrue(rig(async: nil).shell.predictionAsyncOn)
        XCTAssertTrue(rig(async: true).shell.predictionAsyncOn)
        let off = rig(async: false)
        XCTAssertFalse(off.shell.predictionAsyncOn)
        off.c.type("su3")
        XCTAssertEqual(off.runner.received, 0, "off: the row comes with the key, no job is taken")
        XCTAssertTrue(off.c.panel.visible && !off.c.panel.items.isEmpty, "off: the key's own output carries the row")
    }

    /// The key never waits for the row: its output has none, one job runs at a time and the latest waits, and the applied job draws the row.
    func testTheKeyDrawsTheCompositionAtOnceAndTheJobDrawsTheRow() {
        let r = rig()
        r.c.type("su3")
        XCTAssertFalse(r.c.client.marked.isEmpty, "the composition is drawn")
        XCTAssertFalse(r.c.panel.visible, "no row yet: nothing was on screen to keep")
        XCTAssertEqual(r.runner.received, 1, "one job at a time: the later ones wait")
        XCTAssertEqual(r.runner.held.count, 1)
        r.runner.complete()  // the first job, taken keys ago: stale (code 5), changes nothing
        XCTAssertFalse(r.c.panel.visible)
        XCTAssertEqual(r.runner.received, 2, "the waiting job starts once the first is done")
        r.runner.complete()
        XCTAssertTrue(r.c.panel.visible && !r.c.panel.items.isEmpty && r.c.panel.selected == -1, "the job's apply draws the row")
        XCTAssertGreaterThanOrEqual(r.shell.predTaken, 2, "a job per key that left one")
    }

    // MARK: the waiting state (contract §1.7, §3 item 6)

    /// A new job while a row is on screen: the row stays, drawn, and a click on it picks nothing.
    func testWhileWaitingThePreviousRowStaysDrawnAndTheClickIsInert() {
        let r = rig()
        withRow(r)
        let old = r.c.panel.items, hides = r.c.panel.hides
        r.c.type("s")
        XCTAssertTrue(r.shell.predWaiting)
        XCTAssertTrue(r.c.panel.visible && r.c.panel.items == old && r.c.panel.hides == hides, "the previous row stays on the panel, not hidden")
        let marked = r.c.client.marked, text = r.c.client.text
        r.c.panel.click(0)
        XCTAssertEqual(r.c.client.marked, marked, "a click on the waiting row sends no pick")
        XCTAssertEqual(r.c.client.text, text)
        r.runner.drain()
        XCTAssertFalse(r.shell.predWaiting, "the applied job ended the wait")
        XCTAssertTrue(r.c.panel.visible && !r.c.panel.items.isEmpty)
        r.c.panel.click(0)
        XCTAssertNotEqual(r.c.client.marked, marked, "once the new row is drawn the click picks")
    }

    /// (a) contract §3 item 6: the wait's 100 ms ends before the job: the row is hidden (one timeout hide); the job then applies and draws the row
    /// again: still one timeout hide, no flicker.
    func testTimeoutThenLateApplyIsOneTimeoutHide() {
        let r = rig()
        withRow(r)
        r.c.type("s")
        XCTAssertTrue(r.shell.predWaiting)
        XCTAssertEqual(r.timers.pending.last?.ms, 100, "the wait is 100 ms")
        r.timers.fireLast()
        XCTAssertFalse(r.c.panel.visible, "the timer hid the row")
        XCTAssertFalse(r.shell.predWaiting)
        XCTAssertEqual(r.shell.predLog.timeoutHides, 1)
        r.runner.drain()
        XCTAssertTrue(r.c.panel.visible && !r.c.panel.items.isEmpty, "the late job draws the row again")
        XCTAssertEqual(r.shell.predLog.timeoutHides, 1, "one timeout hide")
        XCTAssertEqual(r.shell.predLog.flickers, 0, "a late apply after a timeout hide is no flicker")
    }

    /// (b) contract §3 item 6: a key the core eats while the shell waits (rule 1o behind an unfinished syllable) gives an output with no new job; the core still owes the
    /// row (`pred_pending`), so the panel is neither redrawn nor hidden, and the job applies afterwards: no hide, no timeout hide, no flicker.
    func testAnEatenKeyWhileWaitingDoesNotHideTheRow() {
        let r = rig()
        withRow(r)
        r.c.type("s")
        XCTAssertTrue(r.shell.predWaiting)
        let old = r.c.panel.items, hides = r.c.panel.hides, taken = r.shell.predTaken
        r.c.type("a", flags: [.option])
        XCTAssertEqual(r.shell.predTaken, taken, "the eaten key left no new job")
        XCTAssertEqual(r.shell.engine?.predPending(), true, "the core still owes the row")
        XCTAssertTrue(r.shell.predWaiting)
        XCTAssertTrue(r.c.panel.visible && r.c.panel.items == old && r.c.panel.hides == hides, "the row stays, not redrawn and not hidden")
        r.runner.drain()
        XCTAssertTrue(r.c.panel.visible && !r.c.panel.items.isEmpty)
        XCTAssertEqual(r.c.panel.hides, hides, "the panel was never hidden")
        XCTAssertEqual(r.shell.predLog.timeoutHides, 0)
        XCTAssertEqual(r.shell.predLog.flickers, 0)
    }

    /// The three ways the wait ends, and a result of code 5 that is none of them: a new output with a row (a catch-up: Tab enters the row) ends it and draws that row;
    /// a job that applies ends it; a stale job's 5 does not end it and does not hide the row.
    func testTheWaitEndsByARowByTheJobAndNotByACodeFive() {
        let r = rig()
        withRow(r)
        r.c.type("s")  // job J1, waiting
        XCTAssertTrue(r.shell.predWaiting)
        r.c.type("u")  // job J2 (J1 now stale), still waiting
        XCTAssertTrue(r.shell.predWaiting)
        let old = r.c.panel.items
        r.runner.complete()  // J1: stale, code 5
        XCTAssertTrue(r.shell.predWaiting, "a 5 does not end the wait")
        XCTAssertTrue(r.c.panel.visible && r.c.panel.items == old, "and does not hide the row")
        // Tab reads the row: the core computes it first, the output carries it, and it is entered.
        r.c.press(48)
        XCTAssertFalse(r.shell.predWaiting, "an output with a row ends the wait")
        XCTAssertTrue(r.c.panel.visible && r.c.panel.selected == 0, "the row of that output is drawn, entered")
        r.runner.drain()  // J2: stale after the catch-up
        XCTAssertEqual(r.c.panel.selected, 0, "the stale job changes nothing")
        XCTAssertEqual(r.shell.predLog.timeoutHides, 0)
        XCTAssertEqual(r.shell.predLog.flickers, 0)
    }

    /// An output that took no job while nothing is owed any more (the key that cleared the row) ends the wait and the panel is decided by it: the row goes.
    func testAnOutputWithNothingOwedEndsTheWaitAndHidesTheRow() {
        let r = rig()
        withRow(r)
        r.c.type("s")
        XCTAssertTrue(r.shell.predWaiting)
        r.c.press(Keys.esc)  // drops the unfinished symbol: the core catches the row up, then clears it, and takes no new job
        XCTAssertFalse(r.shell.predWaiting, "nothing is owed any more: the wait is over")
        XCTAssertFalse(r.c.panel.visible, "and the panel follows the output: no row")
        r.runner.drain()
        XCTAssertFalse(r.c.panel.visible, "the job that was coming is stale and draws nothing")
        XCTAssertEqual(r.shell.predLog.flickers, 0)
    }

    // MARK: the timing log (docs/spec/macos-shell.md §14.5)

    /// The log has the mode, one `key` and `marked` per key, the row events, `delivered` for the key before, and the core's catch-up count; off by default, and
    /// it holds no typed text.
    func testTheTimingLogRecordsKeysRowsAndCatchUps() {
        let r = rig()
        XCTAssertEqual(r.shell.predLog.lines.first, "mode\tbackground")
        withRow(r)
        r.c.type("s")
        r.c.press(48)  // Tab before the job is applied: the core catches the row up itself
        let lines = r.shell.predLog.lines
        XCTAssertTrue(lines.contains { $0.hasPrefix("key\t1\t") } && lines.contains { $0.hasPrefix("marked\t1\t") })
        XCTAssertTrue(lines.contains { $0.hasPrefix("row\t") && $0.hasSuffix("\tdrawn") })
        XCTAssertTrue(lines.contains { $0.hasPrefix("delivered\t3\t1") }, "the row of key 3 was drawn before key 4: \(lines)")
        func count(_ key: Int) -> Int? { lines.first { $0.hasPrefix("catchups\t\(key)\t") }.flatMap { Int($0.split(separator: "\t").last ?? "") } }
        XCTAssertNotNil(count(4))
        XCTAssertEqual(count(5), count(4).map { $0 + 1 }, "the Tab caught the owed row up: one more than the key before: \(lines)")
        for l in lines {
            let f = l.split(separator: "\t", omittingEmptySubsequences: false)
            XCTAssertTrue(["mode", "key", "marked", "row", "delivered", "timeout", "flicker", "catchups"].contains(String(f[0])), "a closed set of lines: \(l)")
            XCTAssertTrue(f.dropFirst().allSatisfy { Int($0) != nil || ["background", "sync", "off", "drawn", "hidden"].contains(String($0)) }, "numbers and words only: \(l)")
        }
        XCTAssertTrue(rig(log: false).shell.predLog.lines.isEmpty, "off unless the preference says so")
        XCTAssertEqual(rig(async: false).shell.predLog.lines.first, "mode\tsync")
    }

    /// A stale job of an engine that was rebuilt is not applied (the shell compares engines), and the timer of a wait that ended does nothing.
    func testAStaleTimerDoesNothing() {
        let r = rig()
        withRow(r)
        r.c.type("s")
        r.runner.drain()  // the wait ended with the job
        r.timers.fireAll()
        XCTAssertTrue(r.c.panel.visible, "the timer of a wait that is over does not hide the row")
        XCTAssertEqual(r.shell.predLog.timeoutHides, 0)
    }
}
