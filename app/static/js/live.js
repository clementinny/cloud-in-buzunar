// Live numbers from /api/system/live. A page only marks where they go:
//   data-live="cpu"     text        data-spark="cpu"   small chart
//   data-meter="ram"    bar         data-cores         one bar per processor core
//   data-live-panel     shown once the first reading arrives
// Other scripts can listen for "cloud-live-status", "cloud-live-alert" and "cloud-live-state".
(() => {
    "use strict";

    const KEPT = 90;
    const HIDDEN_MS = 10_000;
    const LIMITS = {cpu: [75, 92], ram: [80, 92], disk: [85, 95], heat: [70, 80], batteryHeat: [40, 45]};
    const STATE_TEXT = {live: "Live", connecting: "Connecting…", paused: "Paused", refused: "Unavailable"};

    const panels = document.querySelectorAll("[data-live-panel]");
    let readings = [];
    let source = null;
    let retryTimer = 0;
    let hiddenTimer = 0;
    let failures = 0;
    let state = "connecting";

    const has = (value) => value !== null && value !== undefined && Number.isFinite(Number(value));
    const percent = (used, total) => (has(used) && total > 0 ? used / total * 100 : null);
    const whole = (value, suffix) => (has(value) ? `${Math.round(value)}${suffix}` : "—");

    function bytes(value) {
        if (!has(value)) {
            return "—";
        }
        const units = ["B", "KB", "MB", "GB", "TB"];
        let size = Number(value);
        let unit = 0;
        while (size >= 1000 && unit < units.length - 1) {
            size /= 1024;
            unit += 1;
        }
        return `${unit === 0 || size >= 100 ? Math.round(size) : size.toFixed(1)} ${units[unit]}`;
    }

    function duration(seconds) {
        if (!has(seconds)) {
            return "—";
        }
        const days = Math.floor(seconds / 86400);
        const hours = Math.floor(seconds % 86400 / 3600);
        const minutes = Math.floor(seconds % 3600 / 60);
        return days ? `${days}d ${hours}h` : hours ? `${hours}h ${minutes}m` : `${minutes}m`;
    }

    function level(name, value) {
        const [warning, critical] = LIMITS[name] || [];
        if (!has(value) || warning === undefined) {
            return "";
        }
        return value >= critical ? "critical" : value >= warning ? "warning" : "";
    }

    function describe(reading) {
        const ram = percent(reading.ram?.used, reading.ram?.total);
        const disk = reading.disk?.available ? reading.disk.used_percent : null;
        const heat = reading.heat || {};
        const battery = reading.battery || {};
        const gpu = reading.gpu || {};
        const clocks = (reading.mhz || []).filter(has);
        const watts = has(battery.watts) && Math.abs(battery.watts) >= 0.05
            ? `${Math.abs(battery.watts).toFixed(1)} W ${battery.watts > 0 ? "in" : "out"}`
            : "";
        const heatLevel = level("heat", heat.cpu) || level("batteryHeat", heat.battery);
        return {
            text: {
                cpu: whole(reading.cpu, "%"),
                cpuDetail: [
                    clocks.length ? `up to ${(Math.max(...clocks) / 1000).toFixed(1)} GHz` : "",
                    has(gpu.usage) ? `GPU ${Math.round(gpu.usage)}%` : "",
                ].filter(Boolean).join(" · ") || "No root access",
                ram: whole(ram, "%"),
                ramDetail: `${bytes(reading.ram?.used)} of ${bytes(reading.ram?.total)}`,
                heat: whole(heat.cpu ?? heat.battery, "°"),
                heatDetail: `Battery ${whole(heat.battery, "°")} · GPU ${whole(heat.gpu, "°")}`,
                down: `${bytes(reading.net?.down)}/s`,
                up: `${bytes(reading.net?.up)}/s`,
                battery: whole(battery.percent, "%"),
                batteryDetail: [battery.status || "Unknown", watts].filter(Boolean).join(" · "),
                disk: whole(disk, "%"),
                diskDetail: reading.disk?.available ? `${bytes(reading.disk.free_bytes)} free` : "Not readable",
                uptime: duration(reading.uptime),
            },
            meter: {ram, disk, battery: battery.percent},
            level: {cpu: level("cpu", reading.cpu), ram: level("ram", ram), disk: level("disk", disk), heat: heatLevel,
                battery: has(battery.percent) && battery.percent <= 20 ? "critical" : ""},
        };
    }

    const SERIES = {
        cpu: {lines: [(r) => r.cpu], top: 100},
        ram: {lines: [(r) => percent(r.ram?.used, r.ram?.total)], top: 100},
        heat: {lines: [(r) => r.heat?.cpu], bottom: 20, top: 90},
        net: {lines: [(r) => r.net?.down, (r) => r.net?.up], top: null},
    };

    function draw(svg) {
        const {lines, bottom = 0, top} = SERIES[svg.dataset.spark];
        const values = lines.map((line) => readings.map(line));
        // The network has no natural maximum: the scale follows the traffic, from 20 KB/s up.
        const highest = top ?? Math.max(20_000, ...values.flat().filter(has)) * 1.1;
        const shapes = values.flatMap((line, index) => {
            const points = line.flatMap((value, position) => {
                if (!has(value)) {
                    return [];
                }
                const x = 300 - (readings.length - 1 - position) * (300 / (KEPT - 1));
                const share = Math.min(1, Math.max(0, (value - bottom) / (highest - bottom)));
                return [`${x.toFixed(1)},${(58 - share * 54).toFixed(1)}`];
            });
            if (points.length < 2) {
                return [];
            }
            const first = points[0].split(",")[0];
            const last = points[points.length - 1].split(",")[0];
            return [["polygon", `${first},60 ${points.join(" ")} ${last},60`], ["polyline", points.join(" ")]]
                .map(([name, list]) => {
                    const shape = document.createElementNS("http://www.w3.org/2000/svg", name);
                    shape.setAttribute("points", list);
                    shape.setAttribute("class", `spark-${index}`);
                    return shape;
                });
        });
        svg.replaceChildren(...shapes);
    }

    function drawCores(box, reading) {
        const cores = reading.cores || [];
        while (box.children.length < cores.length) {
            box.append(document.createElement("i"));
        }
        while (box.children.length > cores.length) {
            box.lastChild.remove();
        }
        cores.forEach((usage, index) => {
            const bar = box.children[index];
            bar.style.setProperty("--share", String(has(usage) ? Math.max(0.04, usage / 100) : 0.04));
            bar.classList.toggle("is-high", has(usage) && usage >= 80);
            bar.title = `Core ${index}: ${whole(usage, "%")}${has(reading.mhz?.[index]) ? ` · ${reading.mhz[index]} MHz` : ""}`;
        });
    }

    function render() {
        const reading = readings[readings.length - 1];
        if (!reading) {
            return;
        }
        const {text, meter, level: levels} = describe(reading);
        for (const element of document.querySelectorAll("[data-live]")) {
            const value = text[element.dataset.live];
            if (value !== undefined && element.textContent !== value) {
                element.textContent = value;
            }
        }
        for (const element of document.querySelectorAll("[data-meter]")) {
            element.style.setProperty("--share", String(has(meter[element.dataset.meter]) ? meter[element.dataset.meter] / 100 : 0));
        }
        for (const element of document.querySelectorAll("[data-level]")) {
            element.classList.toggle("is-warning", levels[element.dataset.level] === "warning");
            element.classList.toggle("is-critical", levels[element.dataset.level] === "critical");
        }
        document.querySelectorAll("[data-spark]").forEach(draw);
        document.querySelectorAll("[data-cores]").forEach((box) => drawCores(box, reading));
        for (const panel of panels) {
            panel.hidden = false;
        }
    }

    function announce(name, detail) {
        window.dispatchEvent(new CustomEvent(`cloud-live-${name}`, {detail}));
    }

    function setState(next) {
        state = next;
        for (const element of document.querySelectorAll("[data-live-state]")) {
            element.dataset.liveState = next;
            element.textContent = STATE_TEXT[next];
        }
        announce("state", next);
    }

    function close() {
        window.clearTimeout(retryTimer);
        source?.close();
        source = null;
    }

    // The browser reconnects a dropped stream by itself, but not one that was refused.
    async function retry() {
        close();
        setState("connecting");
        let status = 0;
        try {
            status = (await fetch("/api/system/alerts?limit=1", {cache: "no-store"})).status;
        } catch {
            // The server is restarting or the network is down.
        }
        if (status === 401 || status === 403) {
            setState("refused");
            return;
        }
        failures += 1;
        retryTimer = window.setTimeout(connect, Math.min(30_000, 2000 * failures));
    }

    function connect() {
        close();
        if (document.hidden) {
            setState("paused");
            return;
        }
        const stream = new EventSource("/api/system/live");
        source = stream;
        const listen = (name, use) => stream.addEventListener(name, (event) => {
            if (source === stream) {
                use(JSON.parse(event.data));
            }
        });
        listen("history", (list) => {
            failures = 0;
            readings = list;
            render();
            setState("live");
        });
        listen("vitals", (reading) => {
            readings = [...readings, reading].slice(-KEPT);
            render();
        });
        listen("status", (payload) => announce("status", payload));
        listen("alert", (payload) => announce("alert", payload));
        stream.addEventListener("error", () => {
            if (source !== stream) {
                return;
            }
            if (stream.readyState === EventSource.CLOSED) {
                retry();
            } else {
                setState("connecting");
            }
        });
    }

    // A page nobody looks at does not keep the sensors running.
    document.addEventListener("visibilitychange", () => {
        window.clearTimeout(hiddenTimer);
        if (document.hidden) {
            hiddenTimer = window.setTimeout(() => {
                if (state !== "refused") {
                    close();
                    setState("paused");
                }
            }, HIDDEN_MS);
        } else if (state === "paused") {
            setState("connecting");
            connect();
        }
    });
    window.addEventListener("pagehide", close);
    window.addEventListener("pageshow", (event) => {
        if (event.persisted) {
            connect();
        }
    });

    window.cloudLive = {get state() { return state; }};
    setState("connecting");
    connect();
})();
