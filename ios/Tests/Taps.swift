import XCTest

/// Uses the app as a person does: by tapping what is on the screen. `test.sh` starts the fake servers.
@MainActor final class Taps: XCTestCase {
    private func open(_ folder: String = UUID().uuidString, empty: Bool = false, keep: Int? = nil, news: Bool = false, large: Bool = false) -> XCUIApplication {
        continueAfterFailure = false
        // A test that fails while the phone is turned leaves it so.
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchEnvironment["INWATCH_DEMO"] = ProcessInfo.processInfo.environment["INWATCH_DEMO"]
        app.launchEnvironment["INWATCH_DEMO_FOLDER"] = folder
        app.launchEnvironment["INWATCH_VOICES"] = ProcessInfo.processInfo.environment["INWATCH_VOICES"]
        if empty { app.launchEnvironment["INWATCH_DEMO_EMPTY"] = "yes" }
        if let keep { app.launchEnvironment["INWATCH_DEMO_KEEP"] = "\(keep)" }
        if large {
            app.launchEnvironment["INWATCH_DEMO"] = ProcessInfo.processInfo.environment["INWATCH_DEMO_LARGE"]
            app.launchEnvironment["INWATCH_DEMO_PER_MINUTE"] = "6000"
        }
        if news {
            app.launchEnvironment["INWATCH_DEMO"] = ProcessInfo.processInfo.environment["INWATCH_DEMO_NEWS"]
            app.launchEnvironment["INWATCH_DEMO_NOTES"] = "yes"
        }
        app.launch()
        return app
    }
    private func picture(_ app: XCUIApplication, _ name: String) {
        // Of the app alone, one taken sideways is mostly black.
        let a = XCTAttachment(screenshot: app.frame.width > app.frame.height ? XCUIScreen.main.screenshot() : app.screenshot())
        (a.name, a.lifetime) = (name, .keepAlways)
        add(a)
    }
    private func rows(_ app: XCUIApplication) -> XCUIElementQuery { app.tables["messages"].cells }
    @discardableResult private func wait(_ e: XCUIElement, _ seconds: Double = 15, line: UInt = #line) -> XCUIElement {
        XCTAssert(e.waitForExistence(timeout: seconds), "\(e) did not appear", line: line)
        return e
    }
    private func label(_ row: XCUIElement) -> String { row.buttons.matching(NSPredicate(format: "label CONTAINS ', to '")).firstMatch.label }
    private func text(_ app: XCUIApplication, having s: String) -> XCUIElement { app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", s)).firstMatch }

    func testReadArchiveAndUndo() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        picture(app, "1 list")
        let first = label(rows(app).firstMatch)
        rows(app).firstMatch.tap()
        wait(app.buttons["Archive"])
        wait(app.webViews.firstMatch)
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 10), "The message has no text")
        sleep(1)
        picture(app, "2 message")
        app.buttons["Archive"].tap()
        // It goes away after eight seconds, so no picture may come between: on a busy Mac that takes three.
        // Without the message, later tests find another list than they expect.
        wait(app.buttons["Undo"])
        XCTAssertNotEqual(label(rows(app).firstMatch), first)
        app.buttons["Undo"].tap()
        // It was read in the meantime, so only its beginning is the same.
        let who = String(first.prefix(20))
        expectation(for: NSPredicate { [self] _, _ in MainActor.assumeIsolated { label(rows(app).firstMatch).hasPrefix(who) } }, evaluatedWith: nil)
        waitForExpectations(timeout: 10)
    }

    /// Goes back to the list, where the message stays unread.
    func testMarkUnread() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        let who = String(label(rows(app).firstMatch).prefix(20))
        rows(app).firstMatch.tap()
        let button = wait(app.buttons["Mark as Unread"])
        // Longer than it takes to be marked as read.
        sleep(2)
        picture(app, "56 mark as unread")
        XCTAssert(button.isHittable && app.buttons["Archive"].isHittable && app.buttons["Answer"].isHittable)
        button.tap()
        wait(app.navigationBars["All Inboxes"])
        sleep(2)
        let row = label(rows(app).firstMatch)
        XCTAssert(row.hasPrefix(who) && row.contains("unread"), row)
        picture(app, "57 unread in the list")
    }

    /// Made for a wide window, and has to fit.
    func testNewsletter() {
        let app = open()
        app.buttons["All"].firstMatch.tap()
        wait(rows(app).firstMatch)
        sleep(4)
        rows(app).containing(NSPredicate(format: "label CONTAINS 'This week in manufacturing'")).firstMatch.tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 15))
        sleep(1)
        let page = app.webViews.firstMatch.frame, all = app.frame
        XCTAssert(page.minX >= all.minX && page.maxX <= all.maxX)
        // It asks to be as tall as the window, and has to be as tall as its text instead.
        XCTAssertGreaterThan(page.height, 300)
        XCTAssertGreaterThanOrEqual(page.maxY + 1, text(app, having: "Stop these messages").exists ? text(app, having: "Stop these messages").frame.maxY : app.webViews.links["Stop these messages"].firstMatch.frame.maxY)
        picture(app, "15 newsletter")
        // The sender's address, not only a name, and a question before a link that says one place and opens another.
        XCTAssert(app.staticTexts.containing(NSPredicate(format: "label CONTAINS '@'")).firstMatch.exists)
        let link = app.webViews.links["https://shop.example/terms"].firstMatch
        XCTAssert(link.waitForExistence(timeout: 5))
        // How far down it is depends on how many messages of the conversation are open. It may be behind the bar.
        for _ in 0..<3 where link.frame.maxY > app.buttons["Archive"].firstMatch.frame.minY - 30 { app.swipeUp(velocity: .slow) }
        link.tap()
        XCTAssert(app.alerts.buttons["Open elsewhere.example"].waitForExistence(timeout: 5))
        picture(app, "15 link that leads elsewhere")
        app.alerts.buttons["Cancel"].tap()
        link.press(forDuration: 1.5)
        XCTAssert(app.buttons["Copy Address"].waitForExistence(timeout: 5))
        picture(app, "15 link held")
    }

    /// A white newsletter is dark in a dark window, light again in a light one, and so is the answer to it.
    func testDark() {
        let app = open()
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        /// Opens the newsletter in a theme, looks at it, and goes back to the mailboxes.
        func newsletter(_ theme: String, dark: Bool, line: UInt = #line) {
            choose(app, theme)
            wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'All Inboxes'")).firstMatch).tap()
            wait(app.buttons["All"].firstMatch).tap()
            wait(rows(app).firstMatch)
            sleep(4)
            rows(app).containing(NSPredicate(format: "label CONTAINS 'This week in manufacturing'")).firstMatch.tap()
            XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 15), line: line)
            sleep(1)
            picture(app, "40 newsletter \(theme)")
            let b = brightness(app)
            XCTAssert(dark ? b < 0.35 : b > 0.75, "\(theme) \(b)", line: line)
        }
        newsletter("Light", dark: false)
        for _ in 0..<2 { app.navigationBars.buttons.element(boundBy: 0).tap(); sleep(1) }
        newsletter("Dark", dark: true)
        app.buttons["Answer"].tap()
        wait(app.buttons["Forward"]).tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 15))
        sleep(2)
        picture(app, "42 dark answer")
        XCTAssertLessThan(brightness(app), 0.35)
    }
    /// Chooses a theme by tapping, from the mailboxes, and looks at the page where it is chosen: also what was open must change.
    private func choose(_ app: XCUIApplication, _ name: String, stay: Bool = false, line: UInt = #line) {
        if !app.buttons["Check Everything Now"].exists { wait(app.buttons["Accounts and Sync"], line: line).tap() }
        let menu = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Theme'")).firstMatch
        for _ in 0..<5 where !menu.isHittable { app.swipeUp() }
        // Not while the menu of the choice before is still closing.
        expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: menu)
        waitForExpectations(timeout: 10)
        menu.tap()
        wait(app.buttons[name], line: line).tap()
        wait(app.buttons.matching(NSPredicate(format: "label == %@", "Theme, \(name)")).firstMatch, line: line)
        sleep(2)
        picture(app, "60 settings \(name)")
        let row = app.buttons["Add Account"].frame, dark = name != "Light"
        for (what, area) in [("a row", row), ("beside the rows", CGRect(x: 1, y: row.minY, width: 8, height: row.height))] {
            let b = brightness(app, area)
            XCTAssert(dark ? b < 0.35 : b > 0.75, "\(what) in \(name): \(b)", line: line)
        }
        if stay { return }
        app.buttons["Close"].tap()
        sleep(1)
        let b = brightness(app, app.buttons["Flagged"].frame)
        XCTAssert(dark ? b < 0.35 : b > 0.75, "a mailbox in \(name): \(b)", line: line)
    }
    /// From each theme to each other one while the page stays open, then after opening the app anew. The phone's own light or dark
    /// changes nothing.
    func testThemes() {
        addTeardownBlock { @MainActor in XCUIDevice.shared.appearance = .light }
        let folder = UUID().uuidString
        var app = open(folder)
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        for t in ["Light", "Winamp 98 Tribute", "Dark", "Light", "Dark", "Winamp 98 Tribute", "Light"] { choose(app, t, stay: true) }
        app.buttons["Theme, Light"].tap()
        wait(app.buttons["Winamp 98 Tribute"])
        for t in ["Light", "Dark", "Winamp 98 Tribute"] { XCTAssert(app.buttons[t].exists, t) }
        for t in ["InWatch", "fabrikant.ai"] { XCTAssertFalse(app.buttons[t].exists, t) }
        picture(app, "61 the three themes")
        app.buttons["Light"].tap()
        let bar = CGRect(x: 0, y: 60, width: app.frame.width, height: 50)
        XCUIDevice.shared.appearance = .dark
        choose(app, "Light")
        XCTAssertGreaterThan(brightness(app, bar), 0.75)
        XCUIDevice.shared.appearance = .light
        choose(app, "Winamp 98 Tribute")
        picture(app, "61 mailboxes Winamp")
        app.terminate()
        app = open(folder)
        wait(rows(app).firstMatch)
        sleep(1)
        XCTAssertLessThan(brightness(app, bar), 0.35)
        rows(app).firstMatch.tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 15))
        sleep(1)
        XCTAssertLessThan(brightness(app), 0.35)
        picture(app, "62 message Winamp")
    }
    /// Of a part of the screen, or of the message on it, from 0 to 1. Most of it is background.
    private func brightness(_ app: XCUIApplication, _ part: CGRect? = nil) -> CGFloat {
        let page = part ?? app.webViews.firstMatch.frame.intersection(app.frame.insetBy(dx: 0, dy: 120)), image = app.screenshot().image
        // Only this part, before it is made small. Otherwise what stands around it counts too.
        let k = image.scale, piece = UIImage(cgImage: image.cgImage!.cropping(to: CGRect(x: page.minX * k, y: page.minY * k, width: page.width * k, height: page.height * k))!)
        let small = UIGraphicsImageRenderer(size: CGSize(width: 1, height: 1), format: { $0.scale = 1; return $0 }(UIGraphicsImageRendererFormat())).image { c in
            c.cgContext.interpolationQuality = .high
            piece.draw(in: CGRect(x: 0, y: 0, width: 1, height: 1))
        }
        let data = small.cgImage!.dataProvider!.data! as Data
        return data.prefix(3).reduce(0) { $0 + CGFloat($1) } / 3 / 255
    }

    func testSwipeDoesNotOpen() {
        let app = open()
        app.buttons["All"].firstMatch.tap()
        wait(rows(app).firstMatch)
        sleep(4)
        let before = label(rows(app).element(boundBy: 1))
        rows(app).element(boundBy: 1).swipeLeft(velocity: .slow)
        picture(app, "4 swiped")
        wait(app.buttons["Archive"]).tap()
        wait(app.buttons["Undo"])
        XCTAssert(app.tables["messages"].exists, "The next message was opened")
        XCTAssertNotEqual(label(rows(app).element(boundBy: 1)), before)
        rows(app).element(boundBy: 0).swipeLeft(velocity: .slow)
        wait(app.buttons["Snooze"]).tap()
        wait(app.staticTexts["Tomorrow"]).tap()
        wait(text(app, having: "Snoozed until"))
        rows(app).element(boundBy: 0).swipeRight(velocity: .slow)
        let mark = app.buttons["Unread"].exists ? "Unread" : "Read"
        app.buttons[mark].firstMatch.tap()
        XCTAssert(app.tables["messages"].exists)
    }

    func testMailboxes() {
        let app = open()
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.navigationBars["Mailboxes"])
        sleep(1)
        picture(app, "5 mailboxes")
        for name in ["Flagged", "Snoozed", "Drafts", "Sent", "Outbox", "All Mail"] {
            app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch.tap()
            wait(app.navigationBars[name])
            if ["Flagged", "Sent", "All Mail"].contains(name) { wait(rows(app).firstMatch) }
            app.navigationBars.buttons.element(boundBy: 0).tap()
            wait(app.navigationBars["Mailboxes"])
        }
    }

    func testSearch() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(8)
        app.buttons["Search"].firstMatch.tap()
        let field = wait(app.textFields.firstMatch)
        field.tap()
        field.typeText("checklist")
        wait(rows(app).firstMatch)
        sleep(1)
        picture(app, "6 search")
        rows(app).firstMatch.tap()
        wait(app.buttons["Archive"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(rows(app).firstMatch)
        XCTAssertEqual(app.textFields.firstMatch.value as? String, "checklist")
        app.buttons["Cancel"].tap()
        wait(app.navigationBars["All Inboxes"])
    }

    /// Both times and what came of it stand above the message.
    func testProposedTimes() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(8)
        for (title, who, status) in [("Roadmap review", "Pat Example proposed a new time", "Waiting for your answer."), ("Budget check", "You proposed a new time", "Accepted."),
                                     ("Hiring sync", "You proposed a new time", "Not accepted.")] {
            app.buttons["Search"].firstMatch.tap()
            let field = wait(app.textFields.firstMatch)
            field.tap()
            // What was searched for last is still there.
            if app.buttons["Clear"].exists { app.buttons["Clear"].tap() }
            field.typeText(title)
            wait(rows(app).containing(NSPredicate(format: "label CONTAINS %@", title)).firstMatch).tap()
            wait(text(app, having: who))
            wait(text(app, having: status))
            for name in ["Original: ", "Proposed: "] { XCTAssert(app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch.exists, "\(title) has no \(name)") }
            sleep(1)
            picture(app, "30 \(title)")
            app.navigationBars.buttons.element(boundBy: 0).tap()
            wait(app.buttons["Cancel"]).tap()
            wait(app.navigationBars["All Inboxes"])
        }
    }

    func testWriteAndSend() {
        let app = open()
        wait(rows(app).firstMatch)
        app.buttons["New Message"].firstMatch.tap()
        let to = wait(app.textFields["To"])
        to.tap()
        to.typeText("priya@tallgrass.example,")
        app.textFields["Subject"].tap()
        app.textFields["Subject"].typeText("Friday")
        let body = wait(app.webViews.firstMatch)
        body.tap()
        body.typeText("See you at ten.")
        sleep(1)
        XCTAssert(app.webViews.staticTexts["See you at ten."].exists, "The text was not put above the signature")
        picture(app, "7 writing")
        app.buttons["Send"].firstMatch.tap()
        wait(text(app, having: "Sending"))
        picture(app, "8 sending")
        wait(text(app, having: "Sent to"), 40)
    }

    func testReply() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        rows(app).firstMatch.tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 15))
        app.buttons["Answer"].tap()
        wait(app.buttons["Reply"]).tap()
        wait(app.navigationBars["Answer"])
        let body = wait(app.webViews.firstMatch)
        body.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.05)).tap()
        body.typeText("Thank you.")
        picture(app, "9 answer")
        app.buttons["Close"].firstMatch.tap()
        // Kept as a draft.
        wait(text(app, having: "Continue your answer"))
    }

    /// The Mac app once crashed here.
    func testReopen() {
        let folder = UUID().uuidString
        var app = open(folder)
        wait(rows(app).firstMatch)
        sleep(5)
        app.terminate()
        app = open(folder)
        wait(rows(app).firstMatch)
        rows(app).firstMatch.tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 15))
        // And away for longer than the app needs to close its connections.
        XCUIDevice.shared.press(.home)
        sleep(12)
        app.activate()
        wait(app.buttons["Archive"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Checked")).firstMatch, 30)
        picture(app, "10 back again")
    }

    func testOtherService() {
        let app = open(empty: true)
        wait(text(app, having: "With an address and a password")).tap()
        let field = wait(app.textFields["Email address"])
        field.tap()
        field.typeText("me@example.org")
        XCTAssert(app.buttons["Continue"].isEnabled)
        picture(app, "14 other service")
    }

    func testAddAccountAndReopen() {
        let folder = UUID().uuidString
        var app = open(folder, empty: true)
        wait(text(app, having: "Gmail and Google Workspace")).tap()
        picture(app, "11 adding")
        wait(app.buttons["Continue"]).tap()
        // The system asks whether the app may use the page.
        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        if system.buttons["Continue"].waitForExistence(timeout: 8) { system.buttons["Continue"].tap() }
        wait(app.webViews.links["Allow"], 30)
        app.webViews.links["Allow"].tap()
        wait(app.buttons["Done"], 30)
        picture(app, "12 added")
        app.buttons["Done"].tap()
        wait(rows(app).firstMatch, 30)
        app.terminate()
        app = open(folder, empty: true)
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        wait(text(app, having: "me@example.com"))
        sleep(1)
        picture(app, "13 accounts")
    }

    func testCalendar() {
        let folder = UUID().uuidString
        var app = open(folder)
        wait(rows(app).firstMatch)
        app.buttons["Calendar"].firstMatch.tap()
        look(app, "Agenda")
        let any = NSPredicate(format: "label CONTAINS 'AM' OR label CONTAINS 'PM' OR label CONTAINS 'all day'")
        // Invented events of this week.
        let events = app.tables["agenda"].buttons.matching(any)
        wait(events.firstMatch, 30)
        sleep(1)
        picture(app, "16 agenda")
        onTop(app, .now)
        // Also with every event there from the start.
        look(app, "Day")
        look(app, "Agenda")
        sleep(1)
        onTop(app, .now)
        // A row that the table keeps for later is there, too, but not on screen.
        events.allElementsBoundByIndex.first { $0.isHittable }!.tap()
        wait(app.navigationBars.buttons.element(boundBy: 0))
        sleep(1)
        picture(app, "17 event")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.buttons["Today"].tap()
        look(app, "Day")
        sleep(1)
        picture(app, "28 day")
        app.buttons["New Event"].tap()
        let title = wait(app.textFields["Title"])
        title.tap()
        title.typeText("Coffee with Sam")
        picture(app, "29 new event")
        app.navigationBars.buttons["Add"].tap()
        // Shown right after it is saved.
        wait(text(app, having: "Coffee with Sam"))
        app.terminate()
        app = open(folder)
        wait(rows(app).firstMatch)
        app.buttons["Calendar"].firstMatch.tap()
        wait(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'Coffee with Sam'")).firstMatch, 30)
        app.buttons["Mail"].firstMatch.tap()
        wait(rows(app).firstMatch)
    }

    // The invented events are described in crates/fake-calendar/src/main.rs.
    private func calendar(_ folder: String = UUID().uuidString, _ view: String = "Agenda") -> XCUIApplication {
        let app = open(folder)
        wait(rows(app).firstMatch)
        app.buttons["Calendar"].firstMatch.tap()
        wait(app.buttons["Today"])
        look(app, view)
        return app
    }
    /// Chooses how the days lie.
    private func look(_ app: XCUIApplication, _ view: String) {
        wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'View: '")).firstMatch).tap()
        wait(app.buttons[view]).tap()
        wait(app.buttons["View: " + view])
    }
    private func spoken(_ d: Date) -> String { d.formatted(.dateTime.weekday(.wide).month(.wide).day()) }
    /// Whether the list of days starts at this one.
    private func onTop(_ app: XCUIApplication, _ d: Date, line: UInt = #line) {
        let list = app.tables["agenda"], name = list.descendants(matching: .any).matching(NSPredicate(format: "label == %@ OR label == %@", spoken(d), spoken(d) + ", today")).firstMatch
        XCTAssert(name.waitForExistence(timeout: 5), "\(spoken(d)) is not in sight", line: line)
        XCTAssertEqual(name.frame.minY, list.frame.minY, accuracy: 12, "The list does not start at \(spoken(d))", line: line)
    }
    /// A day of the strip at the top.
    private func strip(_ app: XCUIApplication, _ d: Date) -> XCUIElement { app.buttons.matching(NSPredicate(format: "label == %@ OR label == %@", spoken(d), spoken(d) + ", today")).firstMatch }
    private func event(_ app: XCUIApplication, _ title: String) -> XCUIElement { app.tables["agenda"].buttons.matching(NSPredicate(format: "label CONTAINS %@", title)).firstMatch }
    /// A day of the week that the invented events are in. It began last Monday, so on the first day of a week it can be the one before.
    @discardableResult private func day(_ app: XCUIApplication, _ name: String) -> Date {
        let c = Calendar(identifier: .gregorian), monday = c.date(byAdding: .day, value: -((c.component(.weekday, from: .now) + 5) % 7), to: .now)!
        let d = c.date(byAdding: .day, value: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"].firstIndex(of: name)!, to: monday)!
        wait(strip(app, .now))
        // Off the screen, it is in the week before.
        if !strip(app, d).exists || !strip(app, d).isHittable { app.otherElements["week"].firstMatch.swipeRight() }
        wait(strip(app, d)).tap()
        return d
    }
    private func gone(_ e: XCUIElement, line: UInt = #line) { XCTAssert(e.waitForNonExistence(timeout: 15), "\(e) is still there", line: line) }

    /// Further down in a form, when the text is large.
    @discardableResult private func reach(_ app: XCUIApplication, _ e: XCUIElement, toTap: Bool = true) -> XCUIElement {
        // Not a swipe, which can go past it.
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.03, dy: 0.45)), to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.03, dy: 0.25))
        for _ in 0..<12 where !(e.waitForExistence(timeout: 1) && (!toTap || e.isHittable)) { from.press(forDuration: 0.05, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 0.2) }
        return wait(e)
    }

    func testRepeatingEvent() {
        let app = calendar()
        day(app, "Wednesday")
        wait(event(app, "Lunch with Sam"), 30)
        app.buttons["New Event"].tap()
        wait(app.textFields["Title"]).typeText("Stretching")
        let repeats = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Repeats'")).firstMatch
        reach(app, repeats).tap()
        wait(app.buttons["By day"]).tap()
        reach(app, text(app, having: "Every day"), toTap: false)
        picture(app, "18 repeating")
        app.navigationBars.buttons["Add"].tap()
        wait(app.buttons["Edit"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Today"]).tap()
        // The first one. It is at the next full hour on Wednesday, which can be below the screen when the list starts today.
        day(app, "Wednesday")
        let seen = wait(event(app, "Stretching"))
        for _ in 0..<4 where !app.frame.contains(CGPoint(x: seen.frame.midX, y: seen.frame.maxY + 100)) { app.tables["agenda"].swipeUp(velocity: .slow) }
        seen.tap()
        wait(app.buttons["Edit"]).tap()
        let title = wait(app.textFields["Title"])
        title.tap()
        title.typeText(" outside")
        app.navigationBars.buttons["Save"].tap()
        wait(app.buttons["All of Them"])
        picture(app, "19 which ones")
        app.buttons["All of Them"].tap()
        gone(app.navigationBars["Edit event"])
        wait(text(app, having: "Stretching outside"))
        app.buttons["Delete"].firstMatch.tap()
        wait(app.buttons["All of Them"]).tap()
        wait(app.buttons["Today"])
        gone(event(app, "Stretching"))
    }

    func testMeetingWithGuests() {
        let app = calendar()
        day(app, "Tuesday")
        wait(event(app, "Design review"), 30).tap()
        wait(text(app, having: "Pat Example"))
        wait(app.buttons["Join Google Meet"])
        sleep(1)
        picture(app, "20 meeting")
        app.buttons["Edit"].tap()
        let title = wait(app.textFields["Title"])
        title.tap()
        title.typeText(" two")
        app.navigationBars.buttons["Save"].tap()
        wait(app.buttons["Save Without Telling Them"])
        picture(app, "21 tell guests")
        app.buttons["Save Without Telling Them"].tap()
        gone(app.navigationBars["Edit event"])
        wait(text(app, having: "Design review two"))
        app.buttons["Delete"].firstMatch.tap()
        wait(app.buttons["Delete Without Telling Them"]).tap()
        wait(app.buttons["Today"])
        gone(event(app, "Design review"))
    }

    func testInvitation() {
        let app = calendar()
        day(app, "Thursday")
        wait(event(app, "Quarterly planning, "), 30).tap()
        wait(text(app, having: "Will you be there?"))
        wait(app.buttons["Join Zoom"])
        picture(app, "22 invitation")
        app.buttons["Maybe"].tap()
        wait(text(app, having: "Your answer: maybe"))
        app.buttons["Yes"].tap()
        wait(text(app, having: "Your answer: yes"))
        app.buttons["Join Zoom"].tap()
        XCTAssert(XCUIApplication(bundleIdentifier: "com.apple.mobilesafari").wait(for: .runningForeground, timeout: 20), "The meeting did not open")
        app.activate()
        wait(text(app, having: "Your answer: yes"))
    }

    func testHideCalendar() {
        let app = calendar()
        day(app, "Tuesday")
        wait(event(app, "Dentist"), 30)
        app.buttons["Calendars"].tap()
        wait(app.navigationBars["Calendars"])
        sleep(1)
        picture(app, "23 calendars")
        // The switches are in the order of the accounts, and the last is that of Dentist.
        let l = app.switches.allElementsBoundByIndex
        l.last!.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        app.buttons["Done"].tap()
        gone(event(app, "Dentist"))
        XCTAssert(event(app, "Customer call").exists)
    }

    func testLeaveWithEventOpen() {
        let folder = UUID().uuidString
        var app = calendar(folder)
        day(app, "Wednesday")
        wait(event(app, "Lunch with Sam"), 30).tap()
        wait(text(app, having: "Corner Cafe"))
        XCUIDevice.shared.press(.home)
        sleep(12)
        app.activate()
        wait(text(app, having: "Corner Cafe"))
        app.terminate()
        app = calendar(folder)
        day(app, "Wednesday")
        wait(event(app, "Lunch with Sam"))
        app.buttons["Mail"].firstMatch.tap()
        wait(rows(app).firstMatch).tap()
        wait(app.buttons["Archive"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.navigationBars["All Inboxes"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Calendar"].firstMatch).tap()
        wait(event(app, "Lunch with Sam"))
    }

    func testAttachments() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(8)
        app.buttons["Search"].firstMatch.tap()
        wait(app.textFields.firstMatch).typeText("contract renewal final draft")
        wait(rows(app).containing(NSPredicate(format: "label CONTAINS 'Contract renewal, final draft'")).firstMatch, 30).tap()
        wait(app.buttons.matching(NSPredicate(format: "label CONTAINS 'renewal-final-draft.pdf'")).firstMatch, 30).tap()
        sleep(3)
        picture(app, "24 file opened")
        wait(app.buttons["QLOverlayDoneButtonAccessibilityIdentifier"], 20).tap()
        wait(app.buttons["Archive"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Cancel"]).tap()
        wait(app.buttons["New Message"].firstMatch).tap()
        wait(app.textFields["To"])
        app.buttons["Attach"].firstMatch.tap()
        wait(app.buttons["Choose Photos"]).tap()
        // The pictures that come with every simulator.
        wait(app.images.matching(NSPredicate(format: "label BEGINSWITH 'Photo'")).firstMatch, 30).tap()
        wait(app.buttons["Add"]).tap()
        let remove = wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Remove '")).firstMatch, 30)
        picture(app, "25 photo attached")
        remove.tap()
        gone(remove)
    }

    func testRemoveAccount() {
        let folder = UUID().uuidString
        var app = open(folder)
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        wait(text(app, having: "me@example.com"))
        app.buttons["Remove Account…"].firstMatch.tap()
        let last = app.buttons["Remove Account"]
        wait(last)
        expectation(for: NSPredicate(format: "enabled == true"), evaluatedWith: last)
        waitForExpectations(timeout: 15)
        picture(app, "26 removing")
        last.tap()
        gone(app.navigationBars["Remove me@example.com?"])
        gone(text(app, having: "me@example.com"))
        wait(text(app, having: "me@example.net"))
        app.terminate()
        app = open(folder, empty: true)
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        wait(text(app, having: "me@example.net"))
        XCTAssertFalse(text(app, having: "me@example.com").exists, "The removed account came back")
    }

    func testAllDayEvent() {
        let app = calendar()
        app.buttons["New Event"].tap()
        wait(app.textFields["Title"]).typeText("Moving day")
        wait(app.switches["All day"]).coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        gone(app.staticTexts["Time zone"])
        app.navigationBars.buttons["Add"].tap()
        // A new event opens.
        wait(app.buttons["Edit"])
        wait(text(app, having: "all day"))
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Today"]).tap()
        wait(event(app, "Moving day"))
        look(app, "Day")
        wait(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Moving day'")).firstMatch)
        sleep(1)
        picture(app, "27 all day")
    }

    func testSelectSeveral() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        app.buttons["List Options"].tap()
        wait(app.buttons["Select Messages"]).tap()
        wait(app.navigationBars["Select"])
        XCTAssertFalse(app.buttons["Archive"].isEnabled)
        rows(app).element(boundBy: 0).tap()
        rows(app).element(boundBy: 2).tap()
        wait(app.navigationBars["2 selected"])
        picture(app, "30 selecting")
        rows(app).element(boundBy: 2).tap()
        wait(app.navigationBars["1 selected"])
        rows(app).element(boundBy: 2).tap()
        app.buttons["Archive"].tap()
        wait(text(app, having: "2 conversations: archived"))
        // Taps open messages again.
        wait(app.navigationBars["All Inboxes"])
        app.buttons["Undo"].tap()
        rows(app).firstMatch.tap()
        wait(app.webViews.firstMatch)
    }

    func testSendLater() {
        let app = open()
        wait(rows(app).firstMatch)
        app.buttons["New Message"].firstMatch.tap()
        let to = wait(app.textFields["To"])
        to.tap()
        to.typeText("priya@tallgrass.example,")
        app.textFields["Subject"].tap()
        app.textFields["Subject"].typeText("Next week")
        app.buttons["Send Later"].tap()
        wait(app.navigationBars["Send later"])
        sleep(1)
        picture(app, "31 send later")
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Tomorrow morning")).firstMatch.tap()
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Outbox")).firstMatch.tap()
        wait(text(app, having: "Next week"))
        picture(app, "32 waiting to be sent")
    }

    func testSignature() {
        let folder = UUID().uuidString
        var app = open(folder)
        func signature() -> XCUIElement {
            wait(rows(app).firstMatch)
            app.navigationBars.buttons.element(boundBy: 0).tap()
            wait(app.buttons["Accounts and Sync"]).tap()
            wait(app.buttons["Name, Color and Signature"].firstMatch).tap()
            wait(app.buttons["me@example.com"].firstMatch).tap()
            return wait(app.webViews.firstMatch)
        }
        let page = signature()
        wait(app.webViews.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Sent from home")).firstMatch)
        page.tap()
        page.typeText("Best wishes ")
        sleep(2)
        picture(app, "33 signature")
        app.terminate()
        app = open(folder)
        _ = signature()
        wait(app.webViews.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Best wishes")).firstMatch)
    }

    func testOfferTimes() {
        let app = open()
        wait(rows(app).firstMatch)
        app.buttons["New Message"].firstMatch.tap()
        wait(app.textFields["To"])
        app.buttons["Offer Times"].tap()
        wait(app.navigationBars["Times to offer"])
        // Next week, so that nothing is over yet.
        app.buttons["Next Week"].tap()
        let free = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "10:00"))
        wait(free.firstMatch).tap()
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "10:30")).firstMatch.tap()
        // The last time ends at midnight, which is another day. It is said like the one until noon, without dates.
        func time(_ from: String) -> String { wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@ AND label CONTAINS %@", "11:30", from)).firstMatch).label.components(separatedBy: ", ")[0] }
        let noon = time("AM\u{2009}–"), midnight = time("PM\u{2009}–")
        XCTAssertEqual(midnight, noon.replacingOccurrences(of: "PM", with: "?").replacingOccurrences(of: "AM", with: "PM").replacingOccurrences(of: "?", with: "AM"))
        wait(app.buttons["1 time offered"])
        sleep(1)
        picture(app, "34 offering times")
        app.buttons["1 time offered"].tap()
        for _ in 0..<4 where !text(app, having: "In your message").exists { app.swipeUp() }
        wait(text(app, having: "In your message"))
        picture(app, "35 what is offered")
        app.navigationBars["Offered"].buttons.firstMatch.tap()
        wait(app.buttons["Insert"]).tap()
        wait(app.webViews.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "11")).firstMatch)
        picture(app, "36 times in a message")
    }

    /// What is chosen stays chosen while the list moves, and only what fits all of it is offered.
    func testSelectAcross() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        func row(_ i: Int) -> XCUIElement { rows(app).element(boundBy: i).buttons.matching(NSPredicate(format: "label CONTAINS ', to '")).firstMatch }
        row(0).press(forDuration: 1)
        wait(app.buttons["Select"]).tap()
        wait(app.navigationBars["1 selected"])
        app.tables["messages"].swipeUp()
        app.tables["messages"].swipeUp()
        app.tables["messages"].swipeDown(velocity: .fast)
        app.tables["messages"].swipeDown(velocity: .fast)
        XCTAssert(row(0).isSelected && app.navigationBars["1 selected"].exists)
        XCTAssertFalse(row(1).isSelected)
        // Folders belong to one account.
        // Which messages are first depends on what the tests before this one moved.
        func account(_ i: Int) -> String? { ["@example.com", "@example.net", "@example.org"].first { label(rows(app).element(boundBy: i)).contains($0) } }
        let accounts = (0..<6).map { account($0) }
        guard let a = (1..<6).first(where: { i in accounts[i] != nil && accounts[i] != accounts[0] && accounts[(i + 1)...].contains(accounts[i]) }),
              let b = (a + 1..<6).first(where: { accounts[$0] == accounts[a] }) else { return XCTFail("No two messages of another account near the top: \(accounts)") }
        row(a).tap()
        app.buttons["Move to Folder"].tap()
        wait(text(app, having: "Choose messages of one account"))
        picture(app, "37 two accounts")
        XCTAssert(app.navigationBars["2 selected"].exists)
        row(0).tap()
        let moved = label(rows(app).element(boundBy: a))
        row(b).tap()
        app.buttons["Move to Folder"].tap()
        wait(app.navigationBars["Move to folder"])
        picture(app, "38 folders")
        app.collectionViews.buttons.firstMatch.tap()
        // At once, because the button goes away after 8 seconds, and looking around takes long on a busy Mac.
        wait(app.buttons["Undo"]).tap()
        expectation(for: NSPredicate { [self] _, _ in MainActor.assumeIsolated { label(rows(app).element(boundBy: a)) == moved } }, evaluatedWith: nil)
        waitForExpectations(timeout: 10)
        // Once more, to see that it leaves the list.
        app.buttons["List Options"].tap()
        wait(app.buttons["Select Messages"]).tap()
        wait(app.navigationBars["Select"])
        row(a).tap()
        app.buttons["Move to Folder"].tap()
        wait(app.navigationBars["Move to folder"])
        app.collectionViews.buttons.firstMatch.tap()
        wait(app.buttons["Undo"])
        picture(app, "39 moved")
        XCTAssertNotEqual(label(rows(app).element(boundBy: a)), moved)
        // Swipes work at once.
        app.buttons["List Options"].tap()
        wait(app.buttons["Select Messages"]).tap()
        wait(app.navigationBars["Select"])
        row(1).tap()
        wait(app.buttons["Done"]).tap()
        rows(app).element(boundBy: 1).swipeLeft(velocity: .slow)
        wait(app.buttons["Snooze"])
        XCTAssert(app.buttons["Archive"].exists && app.navigationBars["All Inboxes"].exists)
    }

    func testTakeBackLater() {
        let app = open()
        wait(rows(app).firstMatch)
        app.buttons["New Message"].firstMatch.tap()
        let to = wait(app.textFields["To"])
        to.tap()
        to.typeText("priya@tallgrass.example,")
        app.textFields["Subject"].tap()
        app.textFields["Subject"].typeText("The plan is attached")
        app.buttons["Send Later"].tap()
        func at(_ s: String) -> XCUIElement { app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", s)).firstMatch }
        wait(at("Tomorrow morning")).tap()
        wait(app.buttons["Send Without a File"])
        picture(app, "40 no file")
        app.buttons["Send Without a File"].tap()
        wait(rows(app).firstMatch)
        gone(app.textFields["Subject"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        at("Outbox").tap()
        wait(text(app, having: "The plan is attached")).tap()
        wait(app.buttons["Change Time"])
        picture(app, "41 in the Outbox")
        app.buttons["Change Time"].tap()
        wait(app.navigationBars["Send later"])
        // Close to a weekend there is no "Monday morning" of its own, so the time below the list is used.
        app.swipeUp()
        reach(app, app.buttons["Send Then"]).tap()
        gone(app.navigationBars["Send later"])
        sleep(1)
        picture(app, "42 another time")
        XCTAssertFalse(text(app, having: "Tomorrow 8:00").exists)
        app.buttons["Take Back"].tap()
        wait(app.textFields["Subject"])
        XCTAssertEqual(app.textFields["Subject"].value as? String, "The plan is attached")
        picture(app, "43 taken back")
        app.buttons["Close"].firstMatch.tap()
        wait(text(app, having: "Everything is sent"))
    }

    func testSignatureLeftAtOnce() {
        let folder = UUID().uuidString
        var app = open(folder)
        func signature() -> XCUIElement {
            wait(rows(app).firstMatch)
            app.navigationBars.buttons.element(boundBy: 0).tap()
            wait(app.buttons["Accounts and Sync"]).tap()
            wait(app.buttons["Name, Color and Signature"].firstMatch).tap()
            wait(app.buttons["me@example.com"].firstMatch).tap()
            return wait(app.webViews.firstMatch)
        }
        func says(_ s: String) -> XCUIElement { app.webViews.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", s)).firstMatch }
        // By going back in the same moment.
        let page = signature()
        wait(says("Sent from home"))
        page.tap()
        page.typeText("First words ")
        app.navigationBars["Signature"].buttons.firstMatch.tap()
        wait(app.buttons["me@example.com"].firstMatch).tap()
        wait(says("First words"))
        // And by leaving the app.
        app.webViews.firstMatch.tap()
        app.webViews.firstMatch.typeText("Second words ")
        XCUIDevice.shared.press(.home)
        sleep(2)
        app.terminate()
        app = open(folder)
        _ = signature()
        wait(says("Second words"))
        app.buttons["Use Gmail's"].tap()
        wait(says("Sent from home"))
        gone(says("Second words"))
        picture(app, "44 from Gmail")
    }

    func testOfferSeveralTimes() {
        let app = open()
        wait(rows(app).firstMatch)
        app.buttons["New Message"].firstMatch.tap()
        wait(app.textFields["To"])
        app.buttons["Offer Times"].tap()
        wait(app.navigationBars["Times to offer"])
        app.buttons["Next Week"].tap()
        // Always the same day. Next Tuesday and Wednesday have "Company offsite" as well.
        wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Monday, '")).firstMatch).tap()
        func slot(_ s: String) -> XCUIElement { app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", s)).firstMatch }
        // Beside a meeting, which is said aloud.
        wait(slot("9:30"))
        XCTAssert(slot("9:30").label.contains("busy with Team check-in"), slot("9:30").label)
        slot("10:00").tap()
        slot("10:30").tap()
        slot("11:00").tap()
        wait(app.buttons["1 time offered"])
        XCTAssert(slot("10:30").isSelected && slot("10:30").label.contains("offered"))
        // A piece out of the middle leaves two.
        slot("10:30").tap()
        wait(app.buttons["2 times offered"])
        XCTAssertFalse(slot("10:30").isSelected)
        slot("9:30").tap()
        sleep(1)
        picture(app, "45 several times")
        // Next to the time at ten, so they are one.
        wait(app.buttons["2 times offered"]).tap()
        wait(text(app, having: "Team check-in"))
        picture(app, "46 busy then")
        app.buttons["Add Time"].tap()
        wait(text(app, having: "12:30"))
        app.staticTexts["None"].tap()
        wait(app.buttons["Other…"]).tap()
        sleep(1)
        picture(app, "47 time zones")
        app.typeText("Tokyo")
        wait(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Tokyo")).firstMatch).tap()
        app.swipeUp()
        wait(text(app, having: "Japan"))
        picture(app, "48 two zones")
        app.navigationBars["Offered"].buttons.firstMatch.tap()
        wait(app.buttons["Insert"]).tap()
        let page = app.webViews
        wait(page.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Japan")).firstMatch)
        sleep(1)
        picture(app, "49 in the message")
        // The same times are there again, to change.
        app.buttons["Offer Times"].tap()
        wait(app.buttons["Update"])
        XCTAssert(slot("10:00").isSelected && slot("9:30").isSelected && !slot("10:30").isSelected)
        slot("10:00").tap()
        slot("9:30").tap()
        app.buttons["Update"].tap()
        gone(app.navigationBars["Times to offer"])
        sleep(1)
        picture(app, "50 updated")
        XCTAssertFalse(page.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "9:30")).firstMatch.exists)
    }

    /// Only newer mail stays on the phone. An older message comes when it is opened.
    func testOldMail() {
        let app = open(keep: 3)
        wait(rows(app).firstMatch)
        sleep(10)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "All Mail")).firstMatch.tap()
        wait(rows(app).firstMatch)
        for _ in 0..<12 { app.tables["messages"].swipeUp(velocity: .fast) }
        sleep(1)
        app.tables["messages"].cells.element(boundBy: 3).tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 20), "An older message did not arrive")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        for _ in 0..<4 where !text(app, having: "Space used").exists { app.swipeUp() }
        wait(text(app, having: "Space used"))
        picture(app, "51 what is kept")
    }

    func testReadAloud() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        rows(app).firstMatch.tap()
        wait(app.buttons["Read Aloud"].firstMatch).tap()
        // It says Pause as soon as the voice is asked for, and moves on only when there is sound.
        wait(app.buttons["Pause"])
        let place = app.sliders["Position"], start = wait(place).value as? String
        let moved = expectation(for: NSPredicate { _, _ in place.value as? String != start }, evaluatedWith: nil)
        wait(for: [moved], timeout: 20)
        picture(app, "52 reading aloud")
        // The simulator has only basic voices.
        if app.buttons["Hide This Tip"].exists {
            // With a voice chosen, a better one would not be used, so there is no tip.
            let voice = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Voice, '")).firstMatch
            voice.tap()
            wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Samantha, '")).firstMatch).tap()
            XCTAssert(app.buttons["Hide This Tip"].waitForNonExistence(timeout: 5))
            voice.tap()
            wait(app.buttons["Most natural available"]).tap()
            wait(app.buttons["Hide This Tip"])
            app.buttons["Hide This Tip"].tap()
            XCTAssert(app.buttons["Hide This Tip"].waitForNonExistence(timeout: 5))
        }
        // A choice is taken while the clock runs.
        app.buttons["Back 10 Seconds"].tap()
        app.buttons["Speed, 1×"].tap()
        wait(app.buttons["0.5×"]).tap()
        wait(app.buttons["Speed, 0.5×"])
        // A short message can be over by now, and then this starts it again.
        if app.buttons["Play"].exists { app.buttons["Play"].tap() }
        wait(app.buttons["Pause"]).tap()
        wait(app.buttons["Play"]).tap()
        app.buttons["Stop Reading"].firstMatch.tap()
        XCTAssert(place.waitForNonExistence(timeout: 5))
        // Going back ends it as well.
        app.buttons["Read Aloud"].firstMatch.tap()
        wait(place)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(rows(app).firstMatch)
        XCTAssertFalse(place.exists)
    }

    func testLicenses() {
        let app = open()
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        for _ in 0..<6 where !app.buttons["Licenses"].isHittable { app.swipeUp() }
        wait(app.buttons["Licenses"]).tap()
        for (name, says) in [("Kokoro", "Apache License"), ("ONNX Runtime", "MIT License"), ("Parts of ONNX Runtime", "THIRD PARTY SOFTWARE NOTICES"), ("Rust libraries", "InWatch is built with the following Rust libraries")] {
            wait(app.buttons[name]).tap()
            for _ in 0..<4 where !text(app, having: says).exists { app.swipeUp() }
            wait(text(app, having: says))
            picture(app, "65 license of \(name)")
            app.navigationBars[name].buttons.element(boundBy: 0).tap()
        }
        wait(app.buttons["Kokoro"])
        picture(app, "66 licenses")
    }

    /// The natural voices, if INWATCH_VOICES is a folder on this Mac for their files. Gets them first if it is empty, which is a large download.
    func testNaturalVoice() throws {
        guard let folder = ProcessInfo.processInfo.environment["INWATCH_VOICES"] else { throw XCTSkip("INWATCH_VOICES is not set") }
        var app = open()
        func read() {
            wait(rows(app).firstMatch)
            sleep(4)
            rows(app).firstMatch.tap()
            wait(app.buttons["Read Aloud"].firstMatch).tap()
        }
        func voice(_ n: String, _ seconds: Double = 20) { XCTAssert(app.buttons["Voice, \(n)"].waitForExistence(timeout: seconds), "The voice is not \(n)") }
        func moves() {
            let place = app.sliders["Position"], start = wait(place).value as? String
            wait(for: [expectation(for: NSPredicate { _, _ in place.value as? String != start }, evaluatedWith: nil)], timeout: 30)
        }
        read()
        if !FileManager.default.fileExists(atPath: folder + "/ready-1") {
            picture(app, "60 offer of the natural voices")
            wait(app.buttons["Download"]).tap()
            sleep(2)
            picture(app, "61 getting the natural voices")
            wait(for: [expectation(for: NSPredicate { _, _ in FileManager.default.fileExists(atPath: folder + "/ready-1") }, evaluatedWith: nil)], timeout: 300)
            sleep(1)
            app.buttons["Stop Reading"].firstMatch.tap()
            wait(app.buttons["Read Aloud"].firstMatch).tap()
        }
        voice("Heart")
        moves()
        picture(app, "62 natural voice")
        app.buttons["Voice, Heart"].tap()
        picture(app, "63 voices")
        wait(app.buttons["Michael, Man, American"]).tap()
        voice("Michael")
        moves()
        app.terminate()
        // As if InWatch had ended in the middle of a phrase.
        FileManager.default.createFile(atPath: folder + "/working", contents: nil)
        app = open()
        read()
        wait(app.buttons["Use Again"])
        picture(app, "64 after a crash")
        app.buttons["Use Again"].tap()
        voice("Heart")
        moves()
    }

    /// A rule from a message, then turned off, changed and deleted in the list.
    func testRules() {
        let app = open()
        wait(rows(app).firstMatch)
        sleep(4)
        rows(app).firstMatch.tap()
        wait(app.buttons["More"]).tap()
        wait(app.buttons["New Rule…"]).tap()
        wait(app.navigationBars["New Rule"])
        let name = app.textFields["Name of the rule"], create = app.buttons["Create"]
        wait(create)
        expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: create)
        waitForExpectations(timeout: 10)
        picture(app, "53 new rule")
        app.buttons["Add an Action"].tap()
        // The message behind it has such a button too.
        wait(app.collectionViews.buttons["Flag"]).tap()
        for _ in 0..<4 where !name.isHittable { app.swipeUp() }
        name.tap()
        name.typeText("Zebras")
        create.tap()
        // A Microsoft account asks first.
        let stay = app.alerts.buttons["Only in InWatch"]
        if stay.waitForExistence(timeout: 2) { stay.tap() }
        gone(app.navigationBars["New Rule"])

        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        for _ in 0..<4 where !app.buttons["Rules"].isHittable { app.swipeUp() }
        app.buttons["Rules"].tap()
        let on = app.switches["Zebras"]
        for _ in 0..<4 where !on.exists { app.swipeUp() }
        wait(on)
        picture(app, "54 rules")
        XCTAssertEqual(on.value as? String, "1")
        on.switches.firstMatch.tap()
        expectation(for: NSPredicate(format: "value == '0'"), evaluatedWith: on)
        waitForExpectations(timeout: 10)

        let line = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Zebras'")).firstMatch
        line.tap()
        wait(app.navigationBars["Change Rule"])
        for _ in 0..<4 where !name.isHittable { app.swipeUp() }
        name.tap()
        name.typeText(" two")
        app.buttons["Save"].tap()
        gone(app.navigationBars["Change Rule"])
        wait(app.switches["Zebras two"])

        line.swipeLeft()
        wait(app.buttons["Delete"].firstMatch).tap()
        wait(app.buttons["Delete Rule"].firstMatch).tap()
        gone(app.switches["Zebras two"])
    }

    /// Before the first rule goes to Microsoft, InWatch asks. A no keeps it here, and it can become a yes later.
    func testRulesAskFirst() {
        let app = open()
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        for _ in 0..<4 where !app.buttons["Rules"].isHittable { app.swipeUp() }
        app.buttons["Rules"].tap()
        // Google, Microsoft, and the IMAP account.
        let new = app.buttons.matching(identifier: "New Rule…").element(boundBy: 1)
        wait(new).tap()
        wait(app.navigationBars["New Rule"])
        let from = app.textFields["from"], create = app.buttons["Create"]
        wait(from).tap()
        from.typeText("okapi@example.org")
        expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: create)
        waitForExpectations(timeout: 10)
        create.tap()
        wait(app.alerts["Keep rules at Microsoft?"])
        picture(app, "55 rules ask first")
        app.alerts.buttons["Cancel"].tap()
        gone(app.alerts.firstMatch)
        XCTAssertTrue(app.navigationBars["New Rule"].exists)
        create.tap()
        wait(app.alerts.buttons["Only in InWatch"]).tap()
        gone(app.navigationBars["New Rule"])
        let keep = app.buttons["Keep at Microsoft…"]
        wait(keep)
        picture(app, "56 rules kept here")
        keep.tap()
        wait(app.alerts.buttons["Keep at Microsoft"]).tap()
        gone(keep)
        wait(app.buttons.matching(NSPredicate(format: "label CONTAINS 'okapi@example.org' AND label CONTAINS 'Runs at Microsoft'")).firstMatch)
    }

    /// A day of the month opens, a held event moves to another time or day, and the phone can be turned at any moment.
    func testMonthAndMoving() throws {
        let app = calendar(UUID().uuidString, "Month")
        let days = app.buttons.matching(NSPredicate(format: "label MATCHES %@", ".*, [0-9]+ events?")), today = days.matching(NSPredicate(format: "label CONTAINS ', today'")).firstMatch
        wait(today)
        XCTAssert(days.count >= 28)
        sleep(3)
        picture(app, "55 month")
        let title = app.navigationBars.firstMatch.identifier
        app.swipeLeft()
        sleep(1)
        XCTAssertNotEqual(app.navigationBars.firstMatch.identifier, title)
        app.buttons["Today"].tap()
        sleep(1)
        XCTAssertEqual(app.navigationBars.firstMatch.identifier, title)
        // In the last days of a month, today is also in the first week of the next one, which is beside the screen.
        let shown = days.matching(NSPredicate(format: "label CONTAINS ', today'")).allElementsBoundByIndex.first { app.frame.contains(CGPoint(x: $0.frame.midX, y: $0.frame.midY)) }
        try XCTUnwrap(shown).tap()
        wait(app.scrollViews["hours"])
        wait(app.buttons["View: Day"])

        // An event of its own, so that nothing else decides whether it can move.
        look(app, "3-Day")
        app.buttons["New Event"].tap()
        let name = wait(app.textFields["Title"])
        name.tap()
        name.typeText("Movable")
        app.navigationBars.buttons["Add"].tap()
        // It opens by itself.
        wait(app.buttons["Edit"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        let e = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Movable'")).firstMatch
        wait(e)
        let hours = app.scrollViews["hours"]
        func middle() {
            for _ in 0..<4 where !e.isHittable || e.frame.maxY > hours.frame.maxY - 110 || e.frame.minY < hours.frame.minY {
                if e.frame.midY < hours.frame.midY { hours.swipeDown(velocity: .slow) } else { hours.swipeUp(velocity: .slow) }
            }
        }
        middle()
        // Late at night it is at the end of the day, so it moves up.
        func drag(_ by: CGVector) {
            let before = e.label, from = e.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)), was = e.frame
            from.press(forDuration: 0.8, thenDragTo: from.withOffset(by), withVelocity: .slow, thenHoldForDuration: 0.3)
            expectation(for: NSPredicate { _, _ in e.exists && (e.label != before || abs(e.frame.midX - was.midX) > 40) }, evaluatedWith: nil)
            waitForExpectations(timeout: 10)
        }
        drag(CGVector(dx: 0, dy: e.frame.midY > app.frame.midY ? -120 : 120))
        let there = e.frame.midX, time = e.label
        // To the next day, at the same time.
        drag(CGVector(dx: hours.frame.width * 0.29, dy: 0))
        // Beside other events it was narrow, so how far its middle moves depends on them.
        XCTAssertGreaterThan(e.frame.minX, there)
        // Something else can be at that time there.
        func bare(_ s: String) -> String { s.replacingOccurrences(of: ", overlaps another event", with: "") }
        XCTAssertEqual(bare(e.label), bare(time))
        picture(app, "56 moved")
        // It was moved, not opened.
        XCTAssertFalse(app.buttons["Edit"].exists)
        e.tap()
        wait(app.buttons["Edit"])
    }

    /// Upright a day, three days or a month, and sideways a week. Turning the phone keeps the open event and the day.
    func testTurning() {
        let phone = XCUIDevice.shared
        phone.orientation = .portrait
        defer { phone.orientation = .portrait }
        let app = calendar(UUID().uuidString, "3-Day")
        let names = app.scrollViews["hours"]
        wait(names)
        let tuesday = day(app, "Tuesday")
        // One that no other test changes, since they share the servers.
        let one = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Dentist'")).firstMatch
        wait(one, 30)
        sleep(1)
        picture(app, "60 three days")
        app.buttons["Show More Weeks"].tap()
        wait(app.buttons["Show One Week"])
        sleep(1)
        picture(app, "61 more weeks")
        app.buttons["Show One Week"].tap()

        phone.orientation = .landscapeLeft
        wait(app.buttons["View: Week"])
        wait(one)
        sleep(1)
        picture(app, "62 week")
        look(app, "Work Week")
        sleep(1)
        picture(app, "63 work week")
        // The hours start near the present one. At night, the morning is further down, and at noon it is further up.
        func whole() -> Bool { one.isHittable && one.frame.minY >= names.frame.minY && one.frame.maxY <= names.frame.maxY }
        for _ in 0..<6 where !whole() {
            // A swipe would go too far.
            let by = min(max(names.frame.midY - one.frame.midY, -200), 200), from = names.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: by > 0 ? 0.1 : 0.9))
            from.press(forDuration: 0.05, thenDragTo: from.withOffset(CGVector(dx: 0, dy: by)), withVelocity: .slow, thenHoldForDuration: 0.3)
        }
        XCTAssert(whole())
        one.tap()
        wait(app.buttons["Edit"])
        phone.orientation = .portrait
        sleep(2)
        wait(app.buttons["Edit"])
        XCTAssertGreaterThan(app.frame.height, app.frame.width)
        phone.orientation = .landscapeRight
        sleep(2)
        wait(app.buttons["Edit"])
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["View: Work Week"])
        for v in ["Month", "Agenda", "Day", "3-Day"] {
            look(app, v)
            sleep(1)
            picture(app, "64 sideways \(v)")
            if v == "Agenda" { onTop(app, tuesday) }
        }
        look(app, "Week")
        // To the next week and back to this one.
        let title = app.navigationBars.firstMatch.identifier
        app.scrollViews["hours"].swipeLeft()
        sleep(1)
        XCTAssertFalse(one.isHittable)
        app.scrollViews["hours"].swipeRight()
        sleep(1)
        XCTAssertEqual(app.navigationBars.firstMatch.identifier, title)
        XCTAssert(one.isHittable)
        // Each way of holding the phone keeps its own view.
        phone.orientation = .portrait
        wait(app.buttons["View: 3-Day"])
        XCTAssert(strip(app, .now).exists)
        app.buttons["Today"].tap()
        sleep(1)
        XCTAssert(strip(app, .now).isSelected)
    }

    /// Real notifications of new mail, tapped while InWatch is in front, in the background, behind the lock screen and closed.
    func testNotifications() {
        let folder = UUID().uuidString, home = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        // The question can come at any time. Without this, the test system would answer it with "Don't Allow".
        addUIInterruptionMonitor(withDescription: "May InWatch send notifications?") { a in
            guard a.buttons["Allow"].exists else { return false }
            a.buttons["Allow"].tap()
            return true
        }
        let app = open(folder, news: true)
        wait(rows(app).firstMatch)
        // Most of the invented mail is not Focused.
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons["Accounts and Sync"]).tap()
        wait(app.buttons["Name, Color and Signature"].firstMatch).tap()
        wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Notifications'")).firstMatch).tap()
        wait(app.buttons["All mail"]).tap()
        wait(app.buttons["BackButton"]).tap()
        wait(app.buttons["Close"].firstMatch).tap()
        // InWatch asks with the first new message, but only once on each phone.
        let allow = home.buttons["Allow"]
        if allow.waitForExistence(timeout: 45) { allow.tap() }
        let notes = home.descendants(matching: .any).matching(identifier: "NotificationShortLookView")
        var note: XCUIElement { notes.allElementsBoundByIndex.min { $0.frame.minY < $1.frame.minY }! }
        func center() {
            home.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.005)).press(forDuration: 0.05, thenDragTo: home.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.8)))
        }
        /// Taps the newest one, and expects InWatch to show a message and to stay open.
        func tapNote(_ state: String) {
            wait(notes.firstMatch, 60)
            // Several are in a stack, which the first tap unfolds.
            if note.label.contains("Grouped") { note.tap(); sleep(2) }
            let subject = note.staticTexts["NotificationSubtitle"].label
            note.tap()
            sleep(1)
            // In Notification Center, the simulator only shows that it opens to the right.
            if notes.firstMatch.exists { note.swipeRight(velocity: .fast) }
            XCTAssert(app.wait(for: .runningForeground, timeout: 20), "InWatch did not open, \(state)")
            wait(app.buttons["Archive"], 20)
            XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 20), "No message opened, \(state)")
            wait(text(app, having: subject))
            // The app used to be ended a moment after the tap.
            sleep(3)
            XCTAssertEqual(app.state, .runningForeground, "InWatch ended, \(state)")
            picture(app, "57 from a notification, \(state)")
        }
        // From the mailboxes, so that there is the most to open.
        sleep(45)
        center()
        tapNote("in front")

        app.navigationBars.buttons.element(boundBy: 0).tap()
        sleep(45)
        XCUIDevice.shared.press(.home)
        center()
        tapNote("in the background")

        app.navigationBars.buttons.element(boundBy: 0).tap()
        sleep(45)
        XCUIDevice.shared.perform(NSSelectorFromString("pressLockButton"))
        sleep(2)
        XCUIDevice.shared.press(.home)
        sleep(1)
        // What came before the phone was locked is further down.
        home.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.7)).press(forDuration: 0.05, thenDragTo: home.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)))
        tapNote("locked")

        sleep(45)
        app.terminate()
        XCUIDevice.shared.press(.home)
        center()
        tapNote("closed")
    }

    /// The first download of a large mailbox from a service that allows only so much a minute.
    func testLargeMailbox() {
        let folder = UUID().uuidString
        var app = open(folder, large: true)
        // The newest mail is there at once, and can be read.
        wait(rows(app).firstMatch)
        rows(app).firstMatch.tap()
        XCTAssert(app.webViews.staticTexts.firstMatch.waitForExistence(timeout: 30), "The message has no text")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        let getting = NSPredicate(format: "label BEGINSWITH 'Getting older mail'")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        wait(app.buttons.matching(getting).firstMatch, 60)
        // The numbers in "Getting older mail: 1,200 of 20,000".
        func here() -> Int {
            let l = wait(app.buttons.matching(getting).firstMatch, 60).label
            return Int(l.components(separatedBy: " of ")[0].filter(\.isNumber)) ?? 0
        }
        picture(app, "58 getting older mail")
        let before = here()
        XCTAssertGreaterThan(before, 0)

        // Leaving loses nothing.
        XCUIDevice.shared.press(.home)
        sleep(40)
        app.activate()
        XCTAssertGreaterThanOrEqual(here(), before)
        app.terminate()
        app = open(folder, large: true)
        wait(rows(app).firstMatch)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertGreaterThanOrEqual(here(), before)

        wait(app.buttons["Accounts and Sync"]).tap()
        let on = app.buttons["Go On When I Leave InWatch"]
        for _ in 0..<4 where !on.isHittable { app.swipeUp() }
        picture(app, "59 downloading")
        on.tap()
        // iOS may say no, and then InWatch says so.
        let no = app.alerts.firstMatch
        if no.waitForExistence(timeout: 5) { no.buttons.firstMatch.tap() } else { wait(text(app, having: "Goes on when you leave")) }
        let log = app.buttons["Sync Log"]
        for _ in 0..<6 where !log.isHittable { app.swipeUp() }
        log.tap()
        wait(text(app, having: "InWatch on screen"))
        picture(app, "60 sync log")
        // Only the lines of the log. The screens behind it show the address, as they should.
        let shown = app.staticTexts.allElementsBoundByIndex.map(\.label).filter { $0.contains(#/^\d{4}-\d\d-\d\d /#) }
        XCTAssert(shown.contains { $0.contains("Account 1 (Google)") }, "\(shown)")
        XCTAssertFalse(shown.contains { $0.contains("example") || $0.contains("127.0.0.1") }, "\(shown)")
        XCTAssert(app.buttons["Share…"].exists)
    }
}
