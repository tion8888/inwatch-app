import Foundation
import Testing
@testable import InWatch

struct ZoneTests {
    @Test func findsAZoneByAnyOfItsNames() {
        let l = ZonePicker.entries(Date(timeIntervalSince1970: 1_798_000_000))
        #expect(l.count > 300)
        #expect(ZonePicker.find("new york", in: l).first?.id == "America/New_York")
        #expect(ZonePicker.find("york new", in: l).contains { $0.id == "America/New_York" })
        #expect(ZonePicker.find("kolk", in: l).first?.id == "Asia/Kolkata" || ZonePicker.find("calc", in: l).first?.id == "Asia/Calcutta")
        #expect(ZonePicker.find("gmt+5:30", in: l).allSatisfy { $0.about.contains("GMT+5:30") })
        #expect(ZonePicker.find("São", in: l).first?.id == "America/Sao_Paulo" || ZonePicker.find("Sao", in: l).first?.id == "America/Sao_Paulo")
        #expect(ZonePicker.find("nowhere at all", in: l).isEmpty)
    }
}
