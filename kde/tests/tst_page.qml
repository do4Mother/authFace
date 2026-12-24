import QtQuick
import QtTest
import org.authface.settings
import "../ui"
import "../ui/texts.js" as Texts
import "find.js" as Find

TestCase {
    id: test
    name: "Page"
    when: windowShown
    visible: true
    width: 500
    height: 500

    property var setup
    property var page

    Component { id: setups; PretendSetup {} }
    Component { id: pages; FacePage { width: 480; camera: Component { CameraPicture {} } } }

    function open(face) {
        cleanup();
        setup = setups.createObject(null, { face });
        page = pages.createObject(test, { setup });
        waitForRendering(page);
    }
    function cleanup() {
        if (page) page.destroy();
        wait(0);
        if (setup) setup.destroy();
        page = setup = null;
    }
    function click(text) {
        wait(50);
        verify(button(text), text);
        mouseClick(button(text));
    }
    function button(text) { return Find.button(page, text); }
    function says(text) { return Find.text(page, text); }

    function test_what_can_be_done_data() {
        return [
            { tag: "registered", buttons: ["Register again", "Add another look", "Test"] },
            { tag: "none", buttons: ["Register your face"] },
            { tag: "outdated", buttons: ["Register your face"] },
            { tag: "unreadable", buttons: ["Register your face"] },
            { tag: "unavailable", buttons: ["Register your face"], off: true },
            { tag: "not known yet", face: "", buttons: ["Register your face"], off: true },
        ];
    }
    function test_what_can_be_done(row) {
        open(row.face ?? row.tag);
        compare(setup.calls, ["refresh"]);
        for (const name of ["Register again", "Add another look", "Test", "Register your face"]) {
            const found = button(name);
            compare(!!found, row.buttons.includes(name), name);
            if (found) compare(found.enabled, !row.off, name);
        }
    }

    function test_buttons_start_their_task() {
        for (const [name, task] of [["Register again", "register"], ["Add another look", "add"], ["Test", "test"]]) {
            open("registered");
            click(name);
            compare(setup.calls, ["refresh", "start " + task]);
            compare(button("Register again").enabled, false);
            setup.finishWith("not-allowed");
            verify(says("Nothing was changed."));
            compare(button("Register again").enabled, true);
        }
    }

    function test_testing() {
        open("registered");
        click("Test");
        verify(!says("Look at the camera"));
        setup.says({ stage: "starting" });
        verify(says("Look at the camera"));
        compare(page.registerWindow.visible, false);
        setup.finishWith("match");
        verify(says("This is you"));
        verify(page.good);
        click("Test");
        verify(!says("This is you"));
        setup.finishWith("no-match");
        verify(says(Texts.result("no-match")));
        verify(!page.good);
        click("Test");
        setup.finishWith("not-turned");
        verify(says(Texts.result("not-turned")));
        verify(Texts.result("not-turned") !== Texts.other);
        verify(!page.good);
        click("Test");
        click("Cancel");
        compare(setup.calls.slice(-1), ["stop"]);
        compare(page.message, "");
    }

    function test_the_window_opens_and_keeps_its_result() {
        open("none");
        click("Register your face");
        setup.says({ stage: "starting" });
        compare(page.registerWindow.visible, true);
        setup.finishWith("took-too-long");
        compare(page.message, "");
        page.registerWindow.close();
    }

    function test_closing_while_it_saves_still_tells_the_result() {
        open("none");
        click("Register your face");
        setup.says({ stage: "saving" });
        page.registerWindow.close();
        setup.finishWith("registered");
        verify(says("Your face is registered"));
        verify(page.good);
    }

    function test_long_texts_stay_inside() {
        open("registered");
        page.width = 260;
        wait(50);
        const b = button("Add another look");
        verify(b.mapToItem(page, b.width, 0).x <= page.width + 0.5);
    }
}
