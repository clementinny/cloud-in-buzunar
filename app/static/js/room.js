// The room, measured by the sensor node: what it is like now, and how it was.
(() => {
    "use strict";

    const REFRESH_MS = 15_000;
    const HEIGHT = 150;
    const EDGE = {top: 8, right: 46, bottom: 20, left: 40};
    const SVG = "http://www.w3.org/2000/svg";
    // Below this the room is dark: a screen or a street light, not a lamp or the day.
    const DARK = 20;

    const whole = (value) => Math.round(value).toLocaleString("en-GB");
    const one = (value) => value.toFixed(1);
    // Column in the answer, smallest height of the scale, and how the value is written.
    const MEASURES = [
        {name: "Temperature", unit: "°C", column: 1, least: 2, write: one},
        {name: "Humidity", unit: "%", column: 2, least: 10, write: whole},
        {name: "Pressure", unit: "hPa", column: 3, least: 4, write: one},
        {name: "Air", unit: "kΩ", column: 4, least: 10, write: one, scale: 0.001, note: "higher is fresher"},
        {name: "Light", unit: "", column: 5, log: true, write: whole, note: "relative · grey: dark"},
        {name: "Noise", unit: "dB", column: 7, high: 8, least: 20, write: whole, note: "average · shaded up to the loudest"},
        {name: "Battery", unit: "%", column: 6, fixed: [0, 100], write: whole},
    ];
    const AIR = {
        better: "Fresher than usual", usual: "As usual", worse: "Worse than usual", unknown: "Not measured now", learning: "Learning",
    };

    const EVENTS = {
        light_on: "The light was turned on", light_off: "The light was turned off", moved: "The sensor was moved",
        drawer_open: "no longer in place", drawer_closed: "back in place", field: "Something magnetic moved nearby", loud: "A loud noise",
        voice: "Somebody talked", smoke: "It sounded like a smoke alarm", glass: "It sounded like breaking glass", other: "Something else",
    };
    const SWITCHES = {
        light: "The light is turned on", moved: "The sensor is moved", drawer: "The guarded object is gone",
        airing: "The room should be aired", offline: "The sensor is silent for 10 minutes", battery: "Its battery is low", earthquake: "An earthquake is felt", loud: "A loud noise in the quiet room",
        smoke: "A smoke alarm is heard", glass: "Breaking glass is heard",
    };

    const find = (id) => document.querySelector(`#room-${id}`);
    const charts = find("charts");
    const message = find("message");
    const table = find("table");

    let hours = 24;
    let data = null;
    let turn = 0;
    let figures = [];
    let chosen = null;

    const make = (tag, className = "", text = "") => {
        const element = document.createElement(tag);
        element.className = className;
        element.textContent = text;
        return element;
    };
    const draw = (tag, attributes, text = "") => {
        const element = document.createElementNS(SVG, tag);
        for (const [name, value] of Object.entries(attributes)) {
            element.setAttribute(name, value);
        }
        element.textContent = text;
        return element;
    };
    const time = (seconds, options) => new Date(seconds * 1000).toLocaleString("en-GB", options);
    const moment = (seconds) => time(seconds, {day: "numeric", month: "short", hour: "2-digit", minute: "2-digit", ...(hours > 720 ? {year: "numeric"} : {})});
    const withUnit = (measure, value) => `${measure.write(value)}${measure.unit && measure.unit !== "%" ? " " : ""}${measure.unit}`;

    function say(text = "") {
        message.textContent = text;
        message.hidden = !text;
    }

    function ago(seconds) {
        if (seconds < 90) return `${Math.max(0, Math.round(seconds))} s ago`;
        if (seconds < 5400) return `${Math.round(seconds / 60)} min ago`;
        if (seconds < 172_800) return `${Math.round(seconds / 3600)} h ago`;
        return `${Math.round(seconds / 86_400)} days ago`;
    }

    // ---- Now ----

    function tile(name, value, unit = "", under = "", text = false) {
        const element = make("div", "room-tile");
        const number = make("dd", text ? "is-text" : "", value);
        if (unit) {
            number.append(make("small", "", unit));
        }
        element.append(make("dt", "", name), number);
        if (under) {
            element.append(make("dd", "room-under", under));
        }
        return element;
    }

    function drawNow() {
        const {last, air, calibrated} = data;
        const link = find("link");
        link.classList.toggle("is-online", data.online);
        link.classList.toggle("is-silent", !data.online && Boolean(last));
        if (!last) {
            link.textContent = "No sensor has sent anything yet.";
            find("tiles").replaceChildren();
            return;
        }
        const age = data.now - last.at;
        link.textContent = data.online
            ? `Connected · last reading ${ago(age)}${data.rssi === null ? "" : ` · signal ${data.rssi} dBm`}`
            : `The sensor is silent · last reading ${ago(age)}`;
        const known = (value, write = whole) => value === null || value === undefined ? "–" : write(value);
        const right = last.usb ? calibrated.usb : calibrated.battery;
        const airNote = air.state === "learning" ? `${Math.floor(air.known / air.needed * 100)}% of the first half day`
            : air.ratio ? `${Math.round(air.ratio * 100)}% of the usual value` : "";
        find("tiles").replaceChildren(
            tile("Temperature", known(last.temperature, one), "°C", right ? "Calibrated" : calibrated.usb || calibrated.battery ? "Calibrated for the other power source" : "Not calibrated, probably too high"),
            tile("Humidity", known(last.humidity), "%"),
            tile("Pressure", known(last.pressure, one), "hPa"),
            tile("Air", AIR[air.state], "", airNote, true),
            tile("Light", last.light ? (last.light[1] < DARK ? "Dark" : "Lit") : "–", "", last.light ? `Level ${whole(last.light[1])}` : "", true),
            ...((last.sound ?? null) === null ? [] : [tile("Noise", whole(last.sound), "dB", `Loudest ${whole(last.loudest)} dB in 10 s`)]),
            tile("Battery", known(last.battery), "%", last.usb ? "On USB power" : "On battery"),
        );
    }

    // ---- Events and settings ----

    /** A magnet that comes near is felt also when the guarded object is already known by it. */
    function drawEvents() {
        const {closed, open} = data.drawer;
        const shown = data.events.filter((event) => event.kind !== "field" || !(closed && open));
        find("events").replaceChildren(...shown.map((event) => {
            const item = make("li");
            const when = make("time", "", moment(event.at));
            when.dateTime = new Date(event.at * 1000).toISOString();
            const text = make("div", "", `${event.data.name ? `${event.data.name}: ` : ""}${EVENTS[event.kind] || EVENTS.other}`);
            if (event.kind.startsWith("light")) {
                text.append(make("small", "", `Level ${whole(event.data.before)} → ${whole(event.data.after)}`));
            }
            if (event.kind === "loud") {
                text.append(make("small", "", `${whole(event.data.strongest)} dB for ${Math.max(1, Math.round(event.data.seconds))} s, usually ${whole(event.data.usual)} dB`));
            }
            if (event.data.percent) {
                text.append(make("small", "", `${whole(event.data.level)} dB, ${event.data.percent}% sure`));
            }
            item.append(when, text);
            return item;
        }));
        find("quiet").hidden = shown.length > 0;
    }

    /** Of gravity, in words of the USGS scale (Worden 2012); furniture shakes more than the ground. */
    function strength(mg) {
        const words = [[0.3, "hardly noticeable"], [2.8, "weak"], [6.2, "light"], [11.5, "moderate"], [21.5, "strong"], [40.1, "very strong"], [Infinity, "severe"]];
        const percent = mg / 10;
        return `${percent < 1 ? percent.toFixed(2) : one(percent)}% g, ${words.find(([limit]) => percent < limit)[1]}`;
    }

    const PLACES = {node: "Sensor in the room", phone: "Phone in the hall"};
    let waveOf = null;

    function drawQuakes() {
        const line = (at, title, small, button) => {
            const item = make("li");
            const when = make("time", "", moment(at / 1000));
            when.dateTime = new Date(at).toISOString();
            const text = make("div", "", title);
            text.append(...small.map((words) => make("small", "", words)));
            item.append(when, text);
            if (button) item.append(button);
            return item;
        };
        const waves = (shake) => {
            if (!shake.wave) return null;
            const button = make("button", "", "Wave");
            button.type = "button";
            button.setAttribute("aria-label", `Show the wave of ${time(shake.at_ms / 1000, {hour: "2-digit", minute: "2-digit", second: "2-digit"})}, ${PLACES[shake.source]}`);
            button.addEventListener("click", () => showWave(shake));
            return button;
        };
        const seconds = (ms) => `${Math.max(1, Math.round(ms / 1000))} s`;
        const describe = (shake) => shake.horizontal === null ? "still being recorded" : `${strength(Math.max(shake.horizontal, shake.vertical))}, ${seconds(shake.duration_ms)}`;
        find("quakes").replaceChildren(...data.quakes.map((quake) => {
            const {emsc} = quake;
            const title = quake.state === "confirmed" ? `Earthquake M ${one(emsc.magnitude)}, ${emsc.region}` : "Possible earthquake";
            const state = quake.state === "confirmed" ? `Confirmed by EMSC, began at ${time(emsc.at, {hour: "2-digit", minute: "2-digit", second: "2-digit"})}`
                : quake.state === "unlisted" ? "Not in the EMSC catalogue: something else shook both" : "Waiting for EMSC";
            const felt = data.shakes.filter((shake) => shake.quake === quake.id).map((shake) => `${PLACES[shake.source]}: ${describe(shake)}`);
            return line(quake.at_ms, title, [state, ...felt.reverse()]);
        }));
        find("still").hidden = data.quakes.length > 0;
        find("shakes-box").hidden = !data.shakes.length;
        // A redraw would take the focus away from the button that is being used.
        const drawnShakes = JSON.stringify(data.shakes);
        if (find("shakes").dataset.drawn !== drawnShakes) {
            find("shakes").dataset.drawn = drawnShakes;
            find("shakes").replaceChildren(...data.shakes.map((shake) => line(shake.at_ms, PLACES[shake.source],
                [describe(shake), shake.quake ? "Felt by both" : "Felt only here"], waves(shake))));
        }
    }

    async function showWave(shake) {
        waveOf = shake.id;
        const box = find("wave");
        try {
            const response = await fetch(`/api/room/wave?id=${shake.id}`, {cache: "no-store"});
            const wave = await response.json();
            if (!response.ok) throw new Error(wave.error);
            if (waveOf !== shake.id) return;
            const values = wave.tenths_mg.map((axis) => {
                const mean = axis.reduce((sum, value) => sum + value, 0) / axis.length;
                return axis.map((value) => (value - mean) / 10);
            });
            // The same scale for all three, so that they can be compared.
            const top = Math.max(1, ...values.flat().map(Math.abs));
            const caption = make("figcaption", "room-note", `${PLACES[shake.source]}, ${moment(shake.at_ms / 1000)}. At the dashed line it was recognised as more than a knock. Thousandths of gravity (mg), from −${whole(top)} to ${whole(top)}.`);
            box.replaceChildren(caption);
            box.hidden = false;
            values.forEach((axis, index) => box.append(waveChart(axis, "XYZ"[index], top, wave)));
            box.scrollIntoView({block: "nearest", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth"});
        } catch (problem) {
            say(words(problem));
        }
    }

    function waveChart(axis, name, top, wave) {
        const box = make("div", "room-chart");
        const strongest = Math.max(...axis.map(Math.abs));
        const head = make("figcaption", "", `Axis ${name}`);
        head.append(make("span", "", `strongest ${one(strongest)} mg`));
        const [width, height, left] = [600, 92, 34];
        const svg = draw("svg", {role: "img", viewBox: `0 0 ${width} ${height}`, preserveAspectRatio: "none", "aria-label": `Axis ${name}, ${Math.round(axis.length / wave.rate)} seconds, strongest ${one(strongest)} mg`});
        const x = (index) => left + index / Math.max(1, axis.length - 1) * (width - left);
        const y = (value) => (height - 14) / 2 - value / top * (height - 22) / 2;
        svg.append(draw("line", {class: "room-grid", x1: left, x2: width, y1: y(0), y2: y(0)}),
            draw("path", {class: "room-path", "vector-effect": "non-scaling-stroke", style: "stroke-width:1.5", d: axis.map((value, index) => `${index ? "L" : "M"}${x(index).toFixed(1)} ${y(value).toFixed(1)}`).join("")}));
        if (axis.length > wave.before) {
            svg.append(draw("line", {class: "room-began", "vector-effect": "non-scaling-stroke", x1: x(wave.before), x2: x(wave.before), y1: 2, y2: height - 14}));
        }
        const foot = make("small", "room-note", `0 to ${Math.round(axis.length / wave.rate)} s`);
        box.append(head, svg, foot);
        return box;
    }

    function drawSettings() {
        const box = find("alerts");
        if (!box.childElementCount) {
            box.append(...Object.entries(SWITCHES).map(([kind, text]) => {
                const label = make("label");
                const input = make("input");
                input.type = "checkbox";
                input.name = kind;
                label.append(input, make("span", "", text));
                return label;
            }));
        }
        box.querySelectorAll("input:not(:disabled)").forEach((input) => { input.checked = data.alerts[input.name]; });
        const {closed, open, state, lost, name} = data.drawer;
        find("drawer").textContent = !closed && !open ? "Nothing is guarded."
            : !(closed && open) ? `Learned ${closed ? "in place" : "away"}. Now teach it the other one.`
                : lost ? "Paused: the sensor was moved." : `Guarding ${name || "the object"}: ${state === "open" ? "it is away" : "it is in place"}.`;
        const input = find("object");
        if (name && !input.value && document.activeElement !== input) input.value = name;
        find("forget").hidden = !closed && !open;
    }

    async function save(path, body) {
        const response = await fetch(path, {method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify(body)});
        const answer = await response.json();
        if (!response.ok) throw new Error(answer.error);
        return answer;
    }

    const words = (problem) => problem instanceof TypeError ? "The server cannot be reached." : problem.message;

    // ---- Charts ----

    /** Round steps, at most four lines. */
    function ticks(low, high) {
        const rough = (high - low) / 3;
        const power = 10 ** Math.floor(Math.log10(rough));
        const step = [1, 2, 5, 10].map((n) => n * power).find((n) => n >= rough);
        const found = [];
        for (let value = Math.ceil(low / step - 1e-9) * step; value <= high + step * 1e-9; value += step) {
            found.push(Math.abs(value) < step * 1e-9 ? 0 : value);
        }
        return found;
    }

    function scaleOf(measure, values) {
        if (measure.log) {
            const top = Math.max(100, ...values);
            const size = Math.log10(top + 1);
            return {part: (value) => Math.log10(value + 1) / size, lines: [0, 10, 100, 1000, 10_000].filter((value) => value <= top)};
        }
        let [low, high] = measure.fixed || [Math.min(...values), Math.max(...values)];
        if (high - low < (measure.least || 0)) {
            const middle = (low + high) / 2;
            [low, high] = [middle - measure.least / 2, middle + measure.least / 2];
        }
        return {part: (value) => (value - low) / (high - low), lines: ticks(low, high)};
    }

    function timeLines(from, to, width) {
        const span = to - from;
        const steps = [3600, 7200, 10_800, 21_600, 43_200, 86_400, 172_800, 432_000, 864_000, 2_592_000, 5_184_000, 7_776_000];
        const step = steps.find((seconds) => span / seconds <= Math.max(2, width / 72)) || steps.at(-1);
        const first = new Date(from * 1000);
        first.setHours(0, 0, 0, 0);
        const found = [];
        for (let at = first.getTime() / 1000; at < to; at += step) {
            if (at >= from) found.push(at);
        }
        const options = step < 86_400 ? {hour: "2-digit", minute: "2-digit"} : {day: "numeric", month: "short"};
        return found.map((at) => ({at, text: time(at, options)}));
    }

    function chart(measure) {
        const points = data.points.filter((point) => (point[measure.column] ?? null) !== null)
            .map((point) => ({at: point[0], value: point[measure.column] * (measure.scale || 1), high: point[measure.high] ?? null}));
        if (!points.length) return null;

        const figure = make("figure", "room-chart");
        const caption = make("figcaption", "", measure.unit ? `${measure.name}, ${measure.unit}` : measure.name);
        if (measure.note) {
            caption.append(make("span", "", measure.note));
        }
        const svg = draw("svg", {role: "img", tabindex: "0"});
        const values = points.map((point) => point.value);
        svg.setAttribute("aria-label", `${measure.name}: from ${withUnit(measure, Math.min(...values))} to ${withUnit(measure, Math.max(...values))}, last ${withUnit(measure, values.at(-1))}. Use the arrow keys to read the values.`);
        const tip = make("div", "room-tip");
        tip.hidden = true;
        figure.append(caption, svg, tip);

        const item = {measure, points, figure, svg, tip};
        item.paint = () => {
            const width = Math.max(200, svg.clientWidth);
            const [from, to] = [data.from, data.to];
            const x = (at) => EDGE.left + (at - from) / (to - from) * (width - EDGE.left - EDGE.right);
            const scale = scaleOf(measure, measure.high ? [...values, ...points.map((point) => point.high ?? point.value)] : values);
            const y = (value) => HEIGHT - EDGE.bottom - scale.part(value) * (HEIGHT - EDGE.top - EDGE.bottom);
            const parts = [];
            const corner = (at, value) => `${x(at).toFixed(1)} ${y(value).toFixed(1)}`;
            const band = (some) => !measure.high || some.length < 2 ? [] : [draw("path", {class: "room-band",
                d: `M${some.map((point) => corner(point.at, point.high ?? point.value)).join("L")}L${some.toReversed().map((point) => corner(point.at, point.value)).join("L")}Z`})];
            if (measure.log) {
                let dark = null;
                points.forEach((point, index) => {
                    const next = points[index + 1];
                    const ends = !next || next.value >= DARK || next.at - point.at > data.step * 3;
                    if (point.value < DARK) dark ??= point.at;
                    if (dark !== null && ends) {
                        parts.push(draw("rect", {class: "room-dark", x: x(dark), y: EDGE.top, width: Math.max(1, x(Math.min(to, point.at + data.step)) - x(dark)), height: HEIGHT - EDGE.top - EDGE.bottom}));
                        dark = null;
                    }
                });
            }
            for (const value of scale.lines) {
                const digits = Number.isInteger(value) ? whole(value) : String(Number(value.toFixed(2)));
                parts.push(draw("line", {class: "room-grid", x1: EDGE.left, x2: width - EDGE.right, y1: y(value), y2: y(value)}),
                    draw("text", {x: EDGE.left - 6, y: y(value) + 4, "text-anchor": "end"}, digits));
            }
            for (const {at, text} of timeLines(from, to, width - EDGE.left - EDGE.right)) {
                if (x(at) < width - EDGE.right - 14) {
                    parts.push(draw("text", {x: x(at), y: HEIGHT - 4, "text-anchor": x(at) < EDGE.left + 18 ? "start" : "middle"}, text));
                }
            }
            let path = "";
            let part = [];
            points.forEach((point, index) => {
                const before = points[index - 1];
                const starts = !before || point.at - before.at > data.step * 3;
                if (starts) {
                    parts.push(...band(part));
                    part = [];
                }
                part.push(point);
                path += `${starts ? "M" : "L"}${x(point.at).toFixed(1)} ${y(point.value).toFixed(1)}`;
                const after = points[index + 1];
                // A single point between two gaps has no length of its own.
                if (starts && (!after || after.at - point.at > data.step * 3)) path += "h.01";
            });
            parts.push(...band(part));
            const last = points.at(-1);
            parts.push(draw("path", {class: "room-path", d: path}), draw("circle", {class: "room-dot", r: 4, cx: x(last.at), cy: y(last.value)}),
                draw("text", {class: "room-end", x: Math.min(x(last.at) + 8, width - EDGE.right + 8), y: y(last.value) + 4}, measure.write(last.value)));
            const cross = draw("line", {class: "room-cross", y1: EDGE.top, y2: HEIGHT - EDGE.bottom, visibility: "hidden"});
            const dot = draw("circle", {class: "room-dot", r: 4, visibility: "hidden"});
            parts.push(cross, dot);
            svg.replaceChildren(...parts);
            item.x = x;
            item.show = (at) => {
                const point = at === null ? null : nearest(points, at);
                // The other charts may have nothing at this moment.
                const there = point && Math.abs(point.at - at) <= data.step * 2;
                for (const element of [cross, dot]) element.setAttribute("visibility", there ? "visible" : "hidden");
                tip.hidden = !there;
                if (!there) return;
                cross.setAttribute("x1", x(point.at));
                cross.setAttribute("x2", x(point.at));
                dot.setAttribute("cx", x(point.at));
                dot.setAttribute("cy", y(point.value));
                tip.replaceChildren(make("strong", "", withUnit(measure, point.value)), ...(point.high === null ? [] : [make("span", "", `loudest ${withUnit(measure, point.high)}`)]), make("span", "", moment(point.at)));
                const left = x(point.at) + 12;
                tip.style.left = `${Math.max(4, left + 10 + tip.offsetWidth > width ? left - tip.offsetWidth - 12 : left + 12)}px`;
            };
            item.show(chosen);
        };

        const move = (event) => {
            const box = svg.getBoundingClientRect();
            const share = (event.clientX - box.left - EDGE.left) / (box.width - EDGE.left - EDGE.right);
            choose(nearest(points, data.from + share * (data.to - data.from)).at);
        };
        svg.addEventListener("pointermove", move);
        svg.addEventListener("pointerdown", move);
        svg.addEventListener("pointerleave", (event) => event.pointerType === "mouse" && choose(null));
        svg.addEventListener("blur", () => choose(null));
        svg.addEventListener("keydown", (event) => {
            const now = chosen === null ? points.length - 1 : points.indexOf(nearest(points, chosen));
            const to = {ArrowLeft: now - (chosen === null ? 0 : 1), ArrowRight: now + 1, Home: 0, End: points.length - 1, PageUp: now - 10, PageDown: now + 10}[event.key];
            if (event.key === "Escape") choose(null);
            if (to === undefined) return;
            event.preventDefault();
            choose(points[Math.max(0, Math.min(points.length - 1, to))].at);
        });
        return item;
    }

    function nearest(points, at) {
        let [low, high] = [0, points.length - 1];
        while (low < high) {
            const middle = (low + high) >> 1;
            if (points[middle].at < at) low = middle + 1;
            else high = middle;
        }
        const before = points[Math.max(0, low - 1)];
        return at - before.at < points[low].at - at ? before : points[low];
    }

    /** The same moment is marked on every chart. */
    function choose(at) {
        chosen = at;
        figures.forEach((item) => item.show(at));
    }

    function drawCharts() {
        const focused = figures.findIndex((item) => item.svg === document.activeElement);
        figures = MEASURES.map(chart).filter(Boolean);
        charts.replaceChildren(...figures.map((item) => item.figure));
        figures.forEach((item) => item.paint());
        figures[focused]?.svg.focus({preventScroll: true});
        find("empty").hidden = figures.length > 0;
        table.hidden = !figures.length;
        if (table.open) drawTable();
    }

    function drawTable() {
        const head = make("thead");
        const columns = MEASURES.flatMap((m) => m.high ? [m, {...m, name: `${m.name}, loudest`, column: m.high}] : [m]);
        const names = make("tr");
        names.append(make("th", "", "Time"), ...columns.map((m) => make("th", "", m.unit ? `${m.name}, ${m.unit}` : m.name)));
        names.querySelectorAll("th").forEach((cell) => { cell.scope = "col"; });
        head.append(names);
        const body = make("tbody");
        body.append(...data.points.toReversed().map((point) => {
            const row = make("tr");
            row.append(make("td", "", moment(point[0])), ...columns.map((m) => make("td", "", (point[m.column] ?? null) === null ? "–" : m.write(point[m.column] * (m.scale || 1)))));
            return row;
        }));
        table.querySelector("table").replaceChildren(head, body);
    }

    // ---- Talking to the server ----

    async function load(anew = false) {
        const mine = ++turn;
        if (anew) charts.classList.add("is-loading");
        const to = Math.ceil(Date.now() / 60_000) * 60;
        const from = to - hours * 3600;
        try {
            const response = await fetch(`/api/room?from=${from}&to=${to}`, {cache: "no-store"});
            if (mine !== turn) return;
            if (response.status === 401) {
                location.href = "/";
                return;
            }
            const answer = await response.json();
            if (!response.ok) throw new Error(answer.error || "The server did not answer.");
            const same = !anew && data && data.from === from && JSON.stringify(data.points) === JSON.stringify(answer.points);
            data = {...answer, from, to};
            say();
            drawNow();
            drawEvents();
            drawQuakes();
            drawSettings();
            if (!same) drawCharts();
        } catch (problem) {
            if (mine === turn) say(words(problem));
        } finally {
            if (mine === turn) charts.classList.remove("is-loading");
        }
    }

    document.querySelector(".room-tools").addEventListener("click", (event) => {
        const button = event.target.closest("[data-hours]");
        if (!button) return;
        hours = Number(button.dataset.hours);
        chosen = null;
        document.querySelectorAll("[data-hours]").forEach((other) => other.setAttribute("aria-pressed", String(other === button)));
        load(true);
    });

    table.addEventListener("toggle", () => table.open && data && drawTable());

    find("calibration").addEventListener("submit", async (event) => {
        event.preventDefault();
        const note = find("calibrated");
        const button = event.target.querySelector("button");
        button.disabled = true;
        try {
            const answer = await save("/api/room/calibration", {celsius: find("celsius").valueAsNumber});
            note.textContent = `Saved: ${Math.abs(answer.offset).toFixed(1)} °C ${answer.offset < 0 ? "added" : "taken away"} ${answer.usb ? "on USB power" : "on battery"}.`;
            load(true);
        } catch (problem) {
            note.textContent = words(problem);
        } finally {
            button.disabled = false;
        }
    });

    find("alerts").addEventListener("change", async ({target}) => {
        target.disabled = true;
        try {
            data.alerts = (await save("/api/room/alerts", {[target.name]: target.checked})).alerts;
            say();
        } catch (problem) {
            say(words(problem));
        } finally {
            target.disabled = false;
            target.checked = data.alerts[target.name];
        }
    });

    async function teach(button, body) {
        button.disabled = true;
        try {
            const {learned, difference} = await save("/api/room/drawer", body);
            await load();
            if (learned && difference) find("drawer").textContent += ` The two differ by ${one(difference)} µT.`;
        } catch (problem) {
            find("drawer").textContent = words(problem);
        } finally {
            button.disabled = false;
        }
    }

    document.querySelectorAll("[data-learn]").forEach((button) => button.addEventListener("click", () => teach(button, {learn: button.dataset.learn, name: find("object").value.trim() || "Guarded object"})));
    find("forget").addEventListener("click", (event) => {
        find("object").value = "";
        teach(event.currentTarget, {forget: true});
    });

    new ResizeObserver(() => figures.forEach((item) => item.paint())).observe(charts);
    document.addEventListener("visibilitychange", () => document.hidden || load());
    setInterval(() => document.hidden || load(), REFRESH_MS);
    load(true);
})();
