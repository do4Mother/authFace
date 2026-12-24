.pragma library

// What to tell the user, for each word of face-setup.

const problems = {
    "unclear": "The camera cannot see your face clearly. Try other light.",
    "no-face": "Place your face in the frame",
    "several-faces": "Only one person can be in view",
    "too-far": "Move closer",
    "turned-too-far": "Turn back a little",
    "not-straight": "Turn your face to the camera",
    "keep-moving": "Keep moving your head until the ring is full"
};

const results = {
    "registered": "Your face is registered",
    "match": "This is you",
    "no-match": "Not recognised. Try again, or register your face again.",
    "not-turned": "This is you, but your head did not turn enough. Try again and turn it slightly from side to side.",
    "someone-else": "This does not look like the same face. Start again.",
    "not-the-saved-face": "This does not look like the registered face. Register again instead.",
    "too-many-looks": "There is no room for another look. Register again instead.",
    "took-too-long": "This took too long. Your saved face was not changed.",
    "cancelled": "Nothing was changed.",
    "not-allowed": "Nothing was changed.",
    "not-started": "This could not be started, or the password was wrong too often. Nothing was changed.",
    "screen-locked": "The screen was locked, so nothing was changed.",
    "unknown": "It is not certain that your face was saved. Use Test to check.",
    "not-registered": "No face is registered yet.",
    "outdated": "Your face was registered with an older version. Register it again.",
    "camera-busy": "Another program is using the camera. Close it and try again.",
    "no-camera": "No built-in infrared camera was found.",
    "external-camera": "This camera is not built in, so it is not used. The README says how to allow it.",
    "prompt-accepts-face": "The password prompt on this computer also accepts a face, so whoever passes for you could register themselves. Take face unlock out of the PAM file polkit-1 first."
};

const other = "Something went wrong, and nothing was changed. Try again.";

// Trying again right away can help only here.
const worthAnotherTry = ["someone-else", "took-too-long", "camera-busy", "screen-locked", "error"];

function problem(word) {
    return word === "" ? "" : problems[word] ?? "";
}

function result(word) {
    return results[word] ?? other;
}

function canRetry(word) {
    return worthAnotherTry.includes(word);
}
