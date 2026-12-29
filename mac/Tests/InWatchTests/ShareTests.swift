import Bridge
import Testing
@testable import InWatch

/// How far getting older mail is, as the Lock Screen of an iPhone shows it.
struct ShareTests {
    private func account(_ messages: Int64, headers: Int64, content: Int64) -> Account {
        Account(id: 1, provider: "google", address: "a@x.example", connected: true, receivedAt: nil, receiveProblem: nil, lastError: nil, lastErrorAt: nil,
                sendingCheckedAt: nil, sendProblem: nil, messages: messages, headersLeft: headers, contentLeft: content, setAside: 0, complete: false,
                changesWaiting: 0, changesSince: nil, changesProblem: nil)
    }
    @Test func beginsWithWhatIsHere() {
        var s = Share()
        let more = s.count([account(80_000, headers: 60_000, content: 60_000)])
        #expect(more)
        #expect(s.done == 20_000 && s.all == 80_000)
    }
    @Test func countsEveryStep() {
        var s = Share()
        _ = s.count([account(1000, headers: 500, content: 500)])
        var more = s.count([account(1000, headers: 500, content: 500)])
        #expect(!more)
        // Fifty more are in the lists, and ten of them are recent enough for their text.
        more = s.count([account(1000, headers: 450, content: 460)])
        #expect(more)
        #expect(s.done == 550 && s.all == 1010)
        // One text.
        more = s.count([account(1000, headers: 450, content: 459)])
        #expect(more)
        #expect(s.done == 551)
        // More messages are found.
        more = s.count([account(2000, headers: 1450, content: 1459)])
        #expect(!more)
        #expect(s.done == 551 && s.all == 2010)
        more = s.count([account(2000, headers: 0, content: 0)])
        #expect(more)
        #expect(s.done == s.all)
    }
    @Test func nothingToCount() {
        var s = Share()
        let more = s.count([])
        #expect(!more)
        #expect(s.done == 0 && s.all == 1)
    }
}
