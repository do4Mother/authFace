import QtQuick
import QtTest
import org.authface.settings
import "../ui"
import "../ui/texts.js" as Texts
import "find.js" as Find

TestCase {
    id: test
    name: "Registering"
    when: windowShown
    visible: true
    width: 100
    height: 100

    property var setup
    property var window

    Component { id: setups; PretendSetup {} }
    Component { id: windows; RegisterWindow { camera: Component { CameraPicture {} } } }

    function init() {
        setup = setups.createObject(null);
        window = windows.createObject(null, { setup });
    }
    function cleanup() { window.destroy(); wait(0); setup.destroy(); }

    // Buttons that have just appeared get their place with the next picture.
    function click(text) {
        wait(50);
        verify(button(text), text);
        mouseClick(button(text));
    }
    function button(text) { return Find.button(window.contentItem, text); }
    function says(text) { return Find.text(window.contentItem, text); }
    function open(task) {
        setup.start(task ?? "register");
        setup.says({ stage: "starting" });
        tryCompare(window, "visible", true);
        waitForRendering(window.contentItem);
    }

    function test_opens_only_after_the_password() {
        setup.start("register");
        compare(window.visible, false);
        setup.says({ stage: "starting" });
        compare(window.visible, true);
        verify(says("Starting the camera"));
        setup.says({ stage: "find" });
        verify(says("Place your face in the frame"));
        setup.says({ stage: "straight" });
        verify(says("Look straight at the camera"));
        setup.says({ stage: "circle" });
        verify(says("Move your head slowly in a circle"));
    }

    function test_a_test_does_not_open_it() {
        setup.start("test");
        setup.says({ stage: "starting" });
        compare(window.visible, false);
    }

    function test_every_problem_has_a_text() {
        open();
        const words = ["unclear", "no-face", "several-faces", "too-far", "turned-too-far", "not-straight", "keep-moving"];
        for (const word of words) {
            setup.says({ stage: "circle", problem: word });
            verify(Texts.problem(word) !== "", word);
            verify(says(Texts.problem(word)), word);
        }
        setup.says({ problem: "" });
        verify(says("Move your head slowly in a circle"));
    }

    function test_every_failure_has_a_text_data() {
        return [
            { tag: "someone-else", retry: true }, { tag: "took-too-long", retry: true },
            { tag: "camera-busy", retry: true }, { tag: "screen-locked", retry: true },
            { tag: "unknown", retry: false }, { tag: "error", retry: true },
            { tag: "not-the-saved-face", retry: false }, { tag: "too-many-looks", retry: false },
            { tag: "not-registered", retry: false }, { tag: "outdated", retry: false },
            { tag: "no-camera", retry: false }, { tag: "external-camera", retry: false },
            { tag: "prompt-accepts-face", retry: false },
        ];
    }
    function test_every_failure_has_a_text(row) {
        open();
        setup.finishWith(row.tag);
        verify(says(Texts.result(row.tag)));
        compare(Texts.result(row.tag) === Texts.other, row.tag === "error");
        compare(!!button("Try again"), row.retry);
        const label = says(Texts.result(row.tag));
        wait(50);
        verify(label.contentHeight <= label.height + 1, "text is cut off");
        click("Close");
        compare(window.visible, false);
        compare(setup.calls.includes("stop"), false);
    }

    function test_trying_again() {
        open("add");
        setup.finishWith("camera-busy");
        click("Try again");
        compare(setup.calls, ["start add", "start add"]);
        setup.says({ stage: "starting" });
        verify(says("Starting the camera"));
        setup.finishWith("registered");
        verify(says("The new look is added"));
    }

    function test_a_refused_password_on_the_second_try() {
        open();
        setup.finishWith("took-too-long");
        click("Try again");
        setup.finishWith("not-allowed");
        verify(says("Nothing was changed."));
    }

    function test_done() {
        open();
        setup.says({ stage: "circle", directions: [true, true, true, true, true, true, true, true] });
        setup.finishWith("registered");
        verify(says("Your face is registered"));
        window.requestActivate();
        tryCompare(window, "active", true);
        tryCompare(button("Done"), "activeFocus", true);
        keyClick(Qt.Key_Space);
        tryCompare(window, "visible", false);
        compare(setup.calls, ["start register"]);
    }

    function test_cancel_and_escape_and_closing_stop_it_data() {
        return [
            { tag: "button", act: () => click("Cancel") },
            { tag: "escape", act: () => keyClick(Qt.Key_Escape) },
            { tag: "close", act: () => window.close() },
        ];
    }
    function test_cancel_and_escape_and_closing_stop_it(row) {
        open();
        window.requestActivate();
        tryCompare(window, "active", true);
        setup.says({ stage: "circle" });
        row.act();
        compare(setup.calls, ["start register", "stop"]);
        compare(window.visible, false);
        // And it opens again, fresh.
        open();
        verify(says("Starting the camera"));
    }

    function test_saving_cannot_be_cancelled() {
        open();
        setup.says({ stage: "circle" });
        setup.says({ stage: "saving" });
        verify(says("Saving"));
        compare(button("Cancel"), null);
        setup.finishWith("registered");
        verify(says("Your face is registered"));
    }

    function test_asking_for_straight_only_and_finish() {
        open();
        setup.says({ stage: "circle" });
        compare(button("Finish"), null);
        click("I cannot move my head");
        setup.says({ canFinish: true });
        compare(button("I cannot move my head"), null);
        click("Finish");
        compare(setup.calls, ["start register", "straight-only", "finish"]);
    }

    function test_all_controls_are_reached_by_keyboard() {
        open();
        window.requestActivate();
        tryCompare(window, "active", true);
        setup.says({ stage: "circle" });
        wait(50);
        const reached = [];
        for (let i = 0; i < 4; i++) {
            keyClick(Qt.Key_Tab);
            if (window.activeFocusItem?.text) reached.push(window.activeFocusItem.text);
        }
        verify(reached.includes("Cancel") && reached.includes("I cannot move my head"), reached.join());
        for (const b of [button("Cancel"), button("I cannot move my head")])
            verify(b.Accessible.name !== "" || b.text !== "");
    }

    function test_nothing_is_cut_off_when_small() {
        open();
        window.width = window.minimumWidth;
        window.height = window.minimumHeight;
        wait(50);
        setup.says({ stage: "circle", problem: "unclear" });
        wait(50);
        const right = button("I cannot move my head");
        verify(right.mapToItem(window.contentItem, right.width, 0).x <= window.contentItem.width + 0.5);
        const left = button("Cancel");
        verify(left.mapToItem(window.contentItem, left.width, 0).x <= right.mapToItem(window.contentItem, 0, 0).x);
        const label = says(Texts.problem("unclear"));
        verify(label.contentHeight <= label.height + 1);
    }
}
