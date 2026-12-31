// The robot at home: its camera, driving it, and how it is.
(() => {
    "use strict";

    const FRESH_MS = 700;
    const SEND_MS = 100;
    const RADIUS = 65;
    const TOP_SPEED = 130;
    const TOP_TURN = 1800;
    const SVG = "http://www.w3.org/2000/svg";
    const STATES = ["Asleep", "Awake", "Held in a hand", "Fault", "Battery empty"];
    const VOICE = ["Off", "Connecting", "Listening", "Talking"];
    // The bits of the robot's own safety rules, as in rover_stare.h.
    const NOTES = [
        [0x0002, "At an edge: it only moves away from it"], [0x0004, "An edge in front and behind"], [0x0008, "The ground behind it was not seen yet"],
        [0x0010, "A track is stuck"], [0x0020, "Too much current"], [0x0040, "The motor driver reports a fault"], [0x0080, "The battery is low"],
        [0x0100, "The battery is empty"], [0x0400, "The edge sensors are not calibrated"], [0x0800, "The head and the body run different versions"],
        [0x1000, "An edge sensor is blinded by light"], [0x2000, "Charging took too long and was stopped"],
    ];
    const GESTURES = {salut: "Wave", bucurie: "Cheer", da: "Nod", curios: "Look curious", intinde: "Stretch", prinde: "Grip", lasa: "Let go", odihna: "Rest"};
    const EXPRESSIONS = {
        neutru: "Neutral", bucuros: "Happy", curios: "Curious", somnoros: "Sleepy", suparat: "Angry", speriat: "Scared", trist: "Sad", mirat: "Surprised", hotarat: "Determined",
    };
    const CLOSED = {
        4001: "The robot was opened in another window.",
        4002: "Closed after 10 minutes without a command, so that the camera does not stay on.",
        4003: "Your account may no longer drive the robot. Sign in again.",
    };

    const find = (id) => document.querySelector(`#robot-${id}`);
    const link = find("link");
    const message = find("message");
    const stick = find("stick");
    const knob = stick.querySelector("span");
    const picture = find("picture");
    const camera = find("camera");

    let socket = null;
    let status = null;
    let heard = 0;
    let held = false;
    let speed = 0;
    let turn = 0;
    let watching = false;
    let pictureAt = 0;
    let retry = 0;
    let paired = false;

    const make = (tag, text = "") => {
        const element = document.createElement(tag);
        element.textContent = text;
        return element;
    };
    const say = (text = "") => {
        message.textContent = text;
        message.hidden = !text;
    };
    const send = (text) => {
        if (socket?.readyState !== WebSocket.OPEN) return false;
        socket.send(text);
        return true;
    };
    const fresh = () => status && performance.now() - heard < FRESH_MS;

    // ------------------------------------------------------------- the state

    function showStatus() {
        const online = Boolean(status);
        link.classList.toggle("is-online", online);
        link.classList.toggle("is-offline", !online);
        for (const id of ["drive", "state", "moods"]) find(id).hidden = !online;
        if (!online) {
            release();
            watch(false);
            return;
        }
        link.textContent = "Connected";
        const body = status.a === 1;
        const tiles = [
            ["State", body ? STATES[status.s] ?? "Unknown" : "The body does not answer"],
            ["Battery", body ? `${status.b}%${status.c ? ", charging" : ""}` : "Unknown"],
            ["Place", status.d ? "In the dock" : status.k > 0 && status.k < 9 ? "On the way into the dock" : status.x ? "On the floor" : "On the desk"],
            ["Voice", `${VOICE[status.v] ?? "Unknown"}, ${status.vm} min left today`],
        ];
        if (status.tc !== null) tiles.push(["Air", `${(status.tc / 10).toFixed(1)} °C, ${status.h}%`]);
        if (status.l !== null) tiles.push(["Light", `${status.l} lx`]);
        find("tiles").replaceChildren(...tiles.map(([name, value]) => {
            const tile = make("div");
            tile.append(make("dt", name), make("dd", value));
            return tile;
        }));
        const notes = body ? NOTES.filter(([bit]) => status.r & bit).map(([, text]) => text) : [];
        if (status.k === 10) notes.push("It did not find its way into the dock. Bring it closer, in front of it");
        const list = find("notes");
        // Rewritten only when it changes, so that a screen reader is not interrupted five times a second.
        if (list.dataset.now !== notes.join()) {
            list.dataset.now = notes.join();
            list.replaceChildren(...notes.map((text) => make("li", text)));
        }
    }

    function drawBattery(points, now) {
        const from = now - 86400;
        const svg = document.createElementNS(SVG, "svg");
        svg.setAttribute("viewBox", "0 0 1000 100");
        svg.setAttribute("preserveAspectRatio", "none");
        svg.setAttribute("role", "img");
        const values = points.map(([, battery]) => battery);
        svg.setAttribute("aria-label", `Battery between ${Math.min(...values)}% and ${Math.max(...values)}%, now ${values.at(-1)}%`);
        for (const y of [0, 50, 100]) {
            const line = document.createElementNS(SVG, "line");
            for (const [name, value] of Object.entries({x1: 0, x2: 1000, y1: y, y2: y})) line.setAttribute(name, value);
            svg.append(line);
        }
        const path = document.createElementNS(SVG, "path");
        // A gap longer than two samples means that it was not connected: no line is drawn across it.
        path.setAttribute("d", points.map(([at, battery], i) =>
            `${i && at - points[i - 1][0] <= 600 ? "L" : "M"}${((at - from) / 86.4).toFixed(1)} ${100 - battery}`).join(""));
        svg.append(path);
        const labels = make("p");
        labels.append(make("span", "24 hours ago"), make("span", `0 to 100%, now ${values.at(-1)}%`), make("span", "Now"));
        find("chart").replaceChildren(svg, labels);
    }

    async function ask(path, body) {
        const response = await fetch(path, body ? {method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify(body)} : {cache: "no-store"});
        const answer = await response.json().catch(() => ({}));
        if (!response.ok) throw new Error(answer.error || answer.detail || "The server did not answer.");
        return answer;
    }

    async function refresh() {
        const data = await ask("/api/robot");
        paired = data.paired;
        find("forget").hidden = !paired;
        find("history").hidden = data.battery.length < 2;
        if (data.battery.length > 1) drawBattery(data.battery, data.now);
        if (!status) {
            link.classList.add("is-offline");
            link.textContent = !paired ? "No robot is connected yet"
                : data.seen_at ? `Not connected. Last heard ${new Date(data.seen_at * 1000).toLocaleString("en-GB", {dateStyle: "medium", timeStyle: "short"})}` : "Waiting for the robot";
            if (!paired) find("pairing").open = true;
        }
    }

    // -------------------------------------------------------------- pictures

    function watch(on) {
        if (watching === on) return;
        watching = on;
        camera.setAttribute("aria-pressed", String(on));
        find("dark").hidden = false;
        find("dark").textContent = on ? "Waking the camera…" : "The camera is off";
        if (on) {
            // Two on the way: the next one is taken while this one travels.
            send("cadru");
            send("cadru");
            pictureAt = performance.now();
        } else {
            picture.getContext("2d").clearRect(0, 0, picture.width, picture.height);
        }
    }

    async function show(data) {
        if (!watching) return;
        pictureAt = performance.now();
        send("cadru");
        try {
            const image = await createImageBitmap(new Blob([data], {type: "image/jpeg"}));
            if (watching) {
                if (picture.width !== image.width || picture.height !== image.height) [picture.width, picture.height] = [image.width, image.height];
                picture.getContext("2d").drawImage(image, 0, 0);
                find("dark").hidden = true;
            }
            image.close();
        } catch {
            // A damaged picture: the next one is already asked for.
        }
    }

    // --------------------------------------------------------------- driving

    function lean(x, y) {
        const far = Math.hypot(x, y);
        if (far > RADIUS) [x, y] = [x * RADIUS / far, y * RADIUS / far];
        knob.style.transform = `translate(${x}px, ${y}px)`;
        speed = Math.round(-y / RADIUS * TOP_SPEED);
        turn = Math.round(-x / RADIUS * TOP_TURN);
        if (Math.abs(speed) < 12) speed = 0;
        if (Math.abs(turn) < 200) turn = 0;
    }

    function release() {
        if (!held) return;
        held = false;
        speed = turn = 0;
        knob.style.transform = "";
        send("S");
    }

    const follow = (event) => {
        if (!held) return;
        const box = stick.getBoundingClientRect();
        lean(event.clientX - box.left - box.width / 2, event.clientY - box.top - box.height / 2);
    };
    const ARROWS = {ArrowUp: [0, -RADIUS], ArrowDown: [0, RADIUS], ArrowLeft: [-RADIUS, 0], ArrowRight: [RADIUS, 0]};

    stick.addEventListener("pointerdown", (event) => {
        held = true;
        stick.setPointerCapture(event.pointerId);
        follow(event);
    });
    stick.addEventListener("pointermove", follow);
    for (const name of ["pointerup", "pointercancel", "lostpointercapture", "keyup", "blur"]) stick.addEventListener(name, release);
    stick.addEventListener("keydown", (event) => {
        if (!ARROWS[event.key]) return;
        event.preventDefault();
        held = true;
        lean(...ARROWS[event.key]);
    });

    setInterval(() => {
        const late = held && !fresh();
        stick.classList.toggle("is-late", late);
        // The robot's own clock goes back with the command: too old, and the robot ignores it.
        if (held && !late) send(`M ${speed} ${turn} ${status.t}`);
        if (late) say("The connection is too slow to drive now. The robot has stopped.");
        else if (held) say();
        if (watching && performance.now() - pictureAt > 2500) {
            pictureAt = performance.now();
            send("cadru");
        }
    }, SEND_MS);

    // ------------------------------------------------------------ connection

    function connect() {
        find("again").hidden = true;
        socket = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/api/robot/drive`);
        socket.binaryType = "arraybuffer";
        socket.addEventListener("message", ({data}) => {
            retry = 0;
            if (typeof data !== "string") return void show(data);
            const before = Boolean(status);
            status = JSON.parse(data);
            heard = performance.now();
            showStatus();
            if (before !== Boolean(status)) {
                say();
                refresh().catch(() => {});
            }
        });
        socket.addEventListener("close", ({code}) => {
            status = null;
            showStatus();
            if (CLOSED[code]) {
                link.textContent = "Closed";
                say(CLOSED[code]);
                find("again").hidden = code === 4003;
                return;
            }
            link.textContent = "Connecting again…";
            retry = Math.min(retry + 1, 6);
            setTimeout(connect, 500 * 2 ** retry);
        });
    }

    for (const [id, names, letter] of [["gestures", GESTURES, "G"], ["expressions", EXPRESSIONS, "E"]]) {
        for (const [name, text] of Object.entries(names)) {
            const button = make("button", text);
            button.type = "button";
            button.dataset.send = `${letter} ${name}`;
            find(id).append(button);
        }
    }
    document.addEventListener("click", ({target}) => {
        const text = target.closest?.("[data-send]")?.dataset.send;
        if (text) send(text);
    });
    document.addEventListener("visibilitychange", () => {
        if (!document.hidden) return;
        release();
        watch(false);
    });
    find("head").addEventListener("input", ({target}) => send(`N ${target.value}`));
    camera.addEventListener("click", () => watch(!watching));
    find("open").addEventListener("click", () => {
        say();
        connect();
    });

    find("pair").addEventListener("click", async () => {
        if (paired && !confirm("The robot will need this new code; the old one stops working. Continue?")) return;
        try {
            const {code} = await ask("/api/robot/pair", {});
            find("code-text").value = code;
            find("code").hidden = false;
            say();
            await refresh();
        } catch (problem) {
            say(problem.message);
        }
    });
    find("copy").addEventListener("click", async ({target}) => {
        const field = find("code-text");
        field.select();
        try {
            await navigator.clipboard.writeText(field.value);
            target.textContent = "Copied";
        } catch {
            target.textContent = "Selected: copy it with the keyboard";
        }
        setTimeout(() => { target.textContent = "Copy"; }, 3000);
    });
    find("forget").addEventListener("click", async () => {
        if (!confirm("Forget the robot and its battery history?")) return;
        try {
            await ask("/api/robot/forget", {});
            find("code-text").value = "";
            find("code").hidden = true;
            await refresh();
        } catch (problem) {
            say(problem.message);
        }
    });

    refresh().catch((problem) => say(problem.message));
    setInterval(() => refresh().catch(() => {}), 60_000);
    connect();
})();
