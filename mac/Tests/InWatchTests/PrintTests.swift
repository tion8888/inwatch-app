import Bridge
import Foundation
import Testing
@testable import InWatch

struct PrintTests {
    private func message(_ id: Int64, from: String) -> Message {
        Message(id: id, account: 1, remoteId: "\(id)", thread: "t", date: 0, from: Address(name: from, address: "a@example.com"), to: [Address(name: "", address: "b@example.com")],
                subject: "Plans <b>", snippet: "", address: "b@example.com", unread: false, flagged: false, ready: true, error: nil, labels: [], attachments: [])
    }
    @Test func printsOnlyOpenMessagesAndEscapesNames() {
        let l = [message(1, from: "Folded"), message(2, from: "<script>Pat"), message(3, from: "Not here yet")]
        let p = Printing.page(Opened(key: 1, messages: l, bodies: [1: Body(text: "one", html: nil, remotePictures: false), 2: Body(text: "1 < 2", html: nil, remotePictures: false)], expanded: [2, 3]))
        #expect(!p.contains("Folded") && !p.contains("Not here yet"))
        #expect(p.contains("&lt;script>Pat") || p.contains("&lt;script&gt;Pat"))
        #expect(!p.contains("Plans <b>") && !p.contains("1 < 2") && p.contains("1 &lt; 2"))
    }
}
