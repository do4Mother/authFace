import QtQuick

// Has what Setup has, and does nothing by itself.
QtObject {
    property string face: "registered"
    property string task: ""
    property string stage: ""
    property string problem: ""
    property real headX: 0
    property real headY: 0
    property var directions: [false, false, false, false, false, false, false, false]
    property bool canFinish: false
    property var calls: []

    signal stateChanged()
    signal ended(string task, string result)

    function call(what) { calls = calls.concat([what]); }
    function refresh() { call("refresh"); }
    function start(what) { call("start " + what); task = what; stage = ""; problem = ""; canFinish = false; stateChanged(); }
    function stop() { call("stop"); if (stage !== "saving") finishWith("cancelled"); }
    function straightOnly() { call("straight-only"); }
    function finish() { call("finish"); }

    function says(state) { for (const key in state) this[key] = state[key]; stateChanged(); }
    function finishWith(result) { const was = task; task = ""; ended(was, result); }
}
