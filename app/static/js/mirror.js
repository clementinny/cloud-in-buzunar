// The server phone's screen: H.264 from /api/mirror/stream, decoded by the browser (WebCodecs) and
// drawn on a canvas; touches and keys go back through /api/mirror/input, in order.
(() => {
    "use strict";

    const FULL = 10_000;
    const FINGERS = 3;
    const HIDDEN_MS = 20_000;
    const NOTHING = 0;
    const MESSAGE = 2;
    const WHOLE = 3;
    const KEYS = {
        Enter: "enter", Backspace: "delete", Delete: "forward-delete", Escape: "back", Tab: "tab",
        ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right",
    };

    const find = (id) => document.querySelector(`#mirror-${id}`);
    const gate = find("gate");
    const form = find("form");
    const password = find("password");
    const quality = find("quality");
    const openButton = find("open");
    const messageBox = find("message");
    const stage = find("stage");
    const device = find("device");
    const canvas = find("screen");
    const waiting = find("wait");
    const facts = find("facts");
    const picture = canvas.getContext("2d", {alpha: false, desynchronized: true});

    let token = "";
    let stream = null;
    let decoder = null;
    let codec = "";
    let clock = 0;
    let drawn = 0;
    let received = 0;
    let hiddenTimer = 0;
    let retries = 0;
    let lastWords = "";

    function say(text) {
        messageBox.textContent = text;
        messageBox.hidden = !text;
    }

    async function problem(response) {
        const body = await response.json().catch(() => ({}));
        return body.error || `The server answered ${response.status}.`;
    }

    function close(text) {
        const old = token;
        token = "";
        stream?.abort();
        stream = null;
        queue.length = 0;
        fingers.clear();
        closeDecoder();
        window.clearTimeout(hiddenTimer);
        if (document.fullscreenElement) {
            document.exitFullscreen().catch(() => {});
        }
        stage.hidden = true;
        gate.hidden = false;
        openButton.disabled = false;
        say(text);
        if (old) {
            fetch("/api/mirror/stop", {method: "POST", headers: {"X-Mirror-Token": old}, keepalive: true}).catch(() => {});
        }
    }

    // ---- The picture ----

    function closeDecoder() {
        if (decoder && decoder.state !== "closed") {
            decoder.close();
        }
        decoder = null;
        codec = "";
    }

    function draw(frame) {
        const {displayWidth: width, displayHeight: height} = frame;
        if (canvas.width !== width || canvas.height !== height) {
            canvas.width = width;
            canvas.height = height;
            canvas.classList.toggle("is-wide", width > height);
        }
        picture.drawImage(frame, 0, 0);
        frame.close();
        drawn += 1;
        waiting.hidden = true;
        retries = 0;
    }

    /** "avc1.42802a", from the three bytes after the start of the sequence description. */
    function codecOf(data) {
        for (let at = 0; at + 6 < data.length; at += 1) {
            if (data[at] === 0 && data[at + 1] === 0 && data[at + 2] === 1 && (data[at + 3] & 31) === 7) {
                return `avc1.${[4, 5, 6].map((next) => data[at + next].toString(16).padStart(2, "0")).join("")}`;
            }
        }
        return "";
    }

    function show(data, whole, control) {
        if (whole) {
            const next = codecOf(data);
            if (next && (next !== codec || !decoder || decoder.state !== "configured")) {
                closeDecoder();
                decoder = new VideoDecoder({
                    output: draw,
                    error: () => {
                        // One damaged picture spoils the ones after it; a new stream starts clean.
                        if (stream === control) {
                            control.abort();
                        }
                    },
                });
                decoder.configure({codec: next, optimizeForLatency: true});
                codec = next;
            }
        }
        if (!decoder || decoder.state !== "configured") {
            return;
        }
        clock += 16_667;
        decoder.decode(new EncodedVideoChunk({type: whole ? "key" : "delta", timestamp: clock, data}));
    }

    /** Reads `kind, length, data` frames until the stream ends. */
    async function read(body, control) {
        const reader = body.getReader();
        let pending = new Uint8Array(0);
        for (;;) {
            const {done, value} = await reader.read();
            if (done) {
                return;
            }
            received += value.length;
            if (pending.length) {
                const joined = new Uint8Array(pending.length + value.length);
                joined.set(pending);
                joined.set(value, pending.length);
                pending = joined;
            } else {
                pending = value;
            }
            let at = 0;
            while (pending.length - at >= 5) {
                const length = new DataView(pending.buffer, pending.byteOffset + at + 1, 4).getUint32(0);
                if (pending.length - at - 5 < length) {
                    break;
                }
                const kind = pending[at];
                const data = pending.slice(at + 5, at + 5 + length);
                at += 5 + length;
                if (kind === MESSAGE) {
                    lastWords = JSON.parse(new TextDecoder().decode(data)).message;
                    say(lastWords);
                } else if (kind !== NOTHING) {
                    show(data, kind === WHOLE, control);
                }
            }
            pending = pending.subarray(at);
        }
    }

    async function watch() {
        const control = new AbortController();
        stream?.abort();
        stream = control;
        closeDecoder();
        waiting.hidden = false;
        lastWords = "";
        try {
            const response = await fetch(`/api/mirror/stream${quality.value === "low" ? "?quality=low" : ""}`, {
                headers: {"X-Mirror-Token": token}, cache: "no-store", signal: control.signal,
            });
            if (!response.ok) {
                close(await problem(response));
                return;
            }
            await read(response.body, control);
        } catch (error) {
            if (stream !== control) {
                return;
            }
        }
        if (stream !== control || !token) {
            return;
        }
        stream = null;
        if (lastWords) {
            close(lastWords);
        } else if (document.hidden) {
            return;
        } else if (retries < 5) {
            retries += 1;
            window.setTimeout(() => token && !stream && watch(), 400 * retries);
        } else {
            close("The connection to the phone was lost.");
        }
    }

    // ---- Touches and keys ----

    const queue = [];
    const fingers = new Map();
    let sending = false;

    /** One request at a time keeps the order; what gathers meanwhile goes in the next one. */
    async function deliver() {
        if (sending) {
            return;
        }
        sending = true;
        while (queue.length && token) {
            const commands = queue.splice(0, 100);
            try {
                const response = await fetch("/api/mirror/input", {
                    method: "POST",
                    headers: {"Content-Type": "application/json", "X-Mirror-Token": token},
                    body: JSON.stringify({commands}),
                });
                if (response.status === 401 || response.status === 403) {
                    close(await problem(response));
                }
            } catch (error) {
                queue.length = 0;
            }
        }
        sending = false;
    }

    function command(...parts) {
        const last = queue.at(-1);
        // Only the newest place of a moving finger matters.
        if (parts[1] === "move" && last?.[1] === "move" && last[2] === parts[2]) {
            queue[queue.length - 1] = parts;
        } else {
            queue.push(parts);
        }
        deliver();
    }

    function place(event) {
        const box = canvas.getBoundingClientRect();
        const part = (value, size) => Math.round(Math.min(1, Math.max(0, value / size)) * FULL);
        return [part(event.clientX - box.left, box.width), part(event.clientY - box.top, box.height)];
    }

    function freeFinger() {
        const used = new Set(fingers.values());
        for (let finger = 0; finger < FINGERS; finger += 1) {
            if (!used.has(finger)) {
                return finger;
            }
        }
        return -1;
    }

    canvas.addEventListener("pointerdown", (event) => {
        if (event.button !== 0) {
            return;
        }
        event.preventDefault();
        canvas.focus({preventScroll: true});
        endWheel();
        const finger = freeFinger();
        if (finger < 0) {
            return;
        }
        fingers.set(event.pointerId, finger);
        canvas.setPointerCapture(event.pointerId);
        command("touch", "down", finger, ...place(event));
    });
    canvas.addEventListener("pointermove", (event) => {
        if (fingers.has(event.pointerId)) {
            command("touch", "move", fingers.get(event.pointerId), ...place(event));
        }
    });
    for (const name of ["pointerup", "pointercancel"]) {
        canvas.addEventListener(name, (event) => {
            if (fingers.has(event.pointerId)) {
                command("touch", "up", fingers.get(event.pointerId), ...place(event));
                fingers.delete(event.pointerId);
            }
        });
    }
    canvas.addEventListener("contextmenu", (event) => event.preventDefault());

    // The wheel becomes a finger that drags the page and lets go when the wheel rests.
    let wheel = null;

    function endWheel() {
        if (wheel) {
            window.clearTimeout(wheel.timer);
            command("touch", "up", wheel.finger, wheel.x, wheel.y);
            fingers.delete("wheel");
            wheel = null;
        }
    }

    canvas.addEventListener("wheel", (event) => {
        event.preventDefault();
        const step = event.deltaMode === 1 ? event.deltaY * 30 : event.deltaY;
        if (!wheel) {
            const finger = freeFinger();
            if (finger < 0) {
                return;
            }
            const [x, y] = place(event);
            fingers.set("wheel", finger);
            wheel = {finger, x, y, timer: 0};
            command("touch", "down", finger, x, y);
        }
        const height = canvas.getBoundingClientRect().height || 1;
        wheel.y = Math.round(wheel.y - step / height * FULL);
        window.clearTimeout(wheel.timer);
        if (wheel.y < 500 || wheel.y > FULL - 500) {
            wheel.y = Math.min(FULL - 500, Math.max(500, wheel.y));
            command("touch", "move", wheel.finger, wheel.x, wheel.y);
            endWheel();
            return;
        }
        command("touch", "move", wheel.finger, wheel.x, wheel.y);
        wheel.timer = window.setTimeout(endWheel, 140);
    }, {passive: false});

    // Letters typed quickly are sent together: Android needs almost a second for each piece of text.
    let letters = "";
    let lettersTimer = 0;

    function sendLetters() {
        window.clearTimeout(lettersTimer);
        // Text with nothing Android can type would be refused by the server.
        if (/[ -~]/.test(letters.normalize("NFD"))) {
            command("text", letters);
        }
        letters = "";
    }

    canvas.addEventListener("keydown", (event) => {
        if (event.ctrlKey || event.metaKey || event.altKey || event.isComposing) {
            return;
        }
        if (event.key.length === 1) {
            letters += event.key;
            window.clearTimeout(lettersTimer);
            lettersTimer = window.setTimeout(sendLetters, 250);
        } else if (KEYS[event.key] && !(event.key === "Tab" && event.shiftKey)) {
            sendLetters();
            command("key", KEYS[event.key]);
        } else {
            return;
        }
        event.preventDefault();
    });
    canvas.addEventListener("paste", (event) => {
        event.preventDefault();
        letters += (event.clipboardData?.getData("text") || "").replace(/\s+/g, " ").slice(0, 500);
        sendLetters();
    });

    for (const button of document.querySelectorAll("[data-key]")) {
        button.addEventListener("click", () => command("key", button.dataset.key));
    }
    find("text-form").addEventListener("submit", (event) => {
        event.preventDefault();
        const text = find("text");
        letters += text.value;
        sendLetters();
        text.value = "";
    });

    // ---- The session ----

    form.addEventListener("submit", async (event) => {
        event.preventDefault();
        if (!("VideoDecoder" in window)) {
            say(window.isSecureContext
                ? "This browser cannot show the picture. Use a current Chrome, Edge or Safari."
                : "The picture needs the https address of the server.");
            return;
        }
        openButton.disabled = true;
        say("");
        try {
            const response = await fetch("/api/mirror/start", {
                method: "POST",
                headers: {"Content-Type": "application/json"},
                body: JSON.stringify({password: password.value}),
            });
            if (!response.ok) {
                say(await problem(response));
                return;
            }
            token = (await response.json()).token;
            password.value = "";
            retries = 0;
            gate.hidden = true;
            stage.hidden = false;
            canvas.focus({preventScroll: true});
            watch();
        } catch (error) {
            say("The server cannot be reached.");
        } finally {
            openButton.disabled = false;
        }
    });
    find("stop").addEventListener("click", () => close("Disconnected. The phone's screen was turned off again if it was off before."));
    find("full").addEventListener("click", () => device.requestFullscreen?.().then(() => canvas.focus()).catch(() => {}));

    // A tab nobody looks at does not keep the phone recording.
    document.addEventListener("visibilitychange", () => {
        window.clearTimeout(hiddenTimer);
        if (!token) {
            return;
        }
        if (document.hidden) {
            hiddenTimer = window.setTimeout(() => {
                const old = stream;
                stream = null;
                old?.abort();
            }, HIDDEN_MS);
        } else if (!stream) {
            retries = 0;
            watch();
        }
    });
    window.addEventListener("pagehide", () => token && close(""));

    window.setInterval(() => {
        if (token && stream) {
            facts.textContent = `${canvas.width} × ${canvas.height} · ${drawn} fps · ${Math.round(received * 8 / 1000)} kbit/s`;
        }
        drawn = 0;
        received = 0;
    }, 1000);
})();
