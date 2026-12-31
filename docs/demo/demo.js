// The public demo: the real pages of the server, answered by this file instead of the server.
// All people, files, messages and numbers below are invented. Nothing leaves the browser;
// changes live in sessionStorage until the tab is closed.
(() => {
    "use strict";

    const KEY = "cloud-demo-state-5";
    const MB = 1_000_000;
    const now = Date.now();
    const ago = (minutes) => new Date(now - minutes * 60_000).toISOString();
    const wave = (t, period, phase = 0) => Math.sin(t / period * 2 * Math.PI + phase);

    // ------------------------------------------------------------------ data

    function invented() {
        const folder = (path, minutes) => ({path, type: "folder", modified_at: ago(minutes)});
        const file = (path, size, minutes) => ({path, type: "file", size_bytes: size, modified_at: ago(minutes)});
        const alert = (id, minutes, key, category, severity, title, message, type = "triggered") =>
            ({id, alert_key: key, category, severity, title, message, event_type: type, created_at: ago(minutes)});
        return {
            next: 1000,
            files: {
                1: [
                    folder("Documents", 4000), folder("Documents/Contracts", 9000), folder("Photos 2026", 700), folder("Projects", 300),
                    file("Documents/thesis-draft.pdf", 4.8 * MB, 190), file("Documents/Contracts/rent-2026.pdf", 0.4 * MB, 9000),
                    file("Projects/cloud-notes.md", 18_432, 45), file("Projects/budget-2026.xlsx", 96_256, 2100),
                    file("Photos 2026/lake.jpg", 5.1 * MB, 700), file("family-trip.mp4", 734 * MB, 1500), file("camera-roll.zip", 1610 * MB, 60),
                ],
                2: [folder("Homework", 500), file("Homework/physics.pdf", 1.2 * MB, 510), file("playlist.txt", 2_048, 3000)],
            },
            room: {alerts: {light: true, moved: true, drawer: true, airing: true, offline: true, battery: true, earthquake: true, loud: true, smoke: true, glass: true}, drawer: {closed: true, open: true, state: "closed", lost: false, name: "Headphones"}},
            shares: [{id: 1, owner: {id: 1, username: "demo"}, created_by: "demo", file_name: "camera-roll.zip", expires_at: ago(-1300),
                max_downloads: 5, download_count: 2, created_at: ago(140), last_downloaded_at: ago(50), revoked: false, expired: false, exhausted: false}],
            registrations: [{id: 1, username: "maria", created_at: ago(35)}],
            media: [["northern-lights.jpg", "image", 5.4, 200], ["neon-city.jpg", "image", 4.9, 340], ["mountain-lake.jpg", "image", 6.2, 900],
                ["fractal-zoom.mp4", "video", 1.6, 1500], ["desert-dawn.jpg", "image", 3.8, 2900], ["evening-chord.mp3", "audio", 0.2, 4100]]
                .map(([name, type, size, minutes]) => ({name, path: name, media_type: type, mime_type: `${type}/x`, size_bytes: size * MB, modified_at: (now - minutes * 60_000) / 1000})),
            downloads: [
                {gid: "a1", engine: "aria2", name: "debian-13-netinst-arm64.iso", status: "active", total_bytes: 794_820_608, done: 0.41, speed: 8.6 * MB, up: 0},
                {gid: "b2", engine: "transmission", name: "ubuntu-26.04-live-server-arm64.iso", status: "active", total_bytes: 3100 * MB, done: 0.62, speed: 5.4 * MB, up: 310_000, ratio: 0.18, peers: 24},
                {gid: "c3", engine: "transmission", name: "Blender Open Movies (CC BY)", status: "seeding", total_bytes: 2400 * MB, done: 1, speed: 0, up: 420_000, ratio: 1.74, peers: 6},
                {gid: "d4", engine: "aria2", name: "rust-book-offline.zip", status: "complete", total_bytes: 48.2 * MB, done: 1, speed: 0, up: 0},
            ].map((item) => ({...item, since: now})),
            albums: [{id: 1, name: "Northern trip", paths: ["northern-lights.jpg", "mountain-lake.jpg", "fractal-zoom.mp4"], created_at: ago(180), share: null}],
            transmission: true,
            ai: {mode: "quality", online: false},
            chat: [["user", "What can you help me with while I am offline?"],
                ["assistant", "I run on the phone itself, so I can summarize text, explain ideas, draft messages and help with code without an internet connection."]]
                .map(([role, content], i) => ({role, content, created_at: ago(30 - i)})),
            messages: [[2, "Did the backup finish last night?", 64], [1, "Yes, verified at 03:30. I copied it to the laptop too.", 61],
                [2, "Nice. Can you share the camera roll with me?", 58], [1, "Sent you a link. It expires in 24 hours.", 52], [2, "Got it, thanks! Downloading at 11 MB/s.", 50]]
                .map(([sender, content, minutes], i) => ({id: i + 1, sender_id: sender, content, created_at: ago(minutes), read: sender === 1 || i < 4})),
            recording: {actual_mode: "video", camera_facing: "environment", desired_mode: "video", retention_hours: 48},
            recordings: [
                {id: 1, mode: "video", start: 22, voices: [[6, 11.5, "Did you water the plants?"], [21, 25, "Yes, this morning."], [43, 46, null]]},
                {id: 2, mode: "video", start: 33, voices: []},
                {id: 3, mode: "audio", start: 95, voices: [[12, 18, "The package arrives tomorrow at ten."]]},
            ],
            watchers: [
                {id: 3, name: "SSD back in stock", url: "https://example.com/ssd-1tb", mode: "missing", needle: "Out of stock", interval_minutes: 15, enabled: true, last_status: "ok", checked: 3, changed: null},
                {id: 2, name: "Exam timetable", url: "https://example.org/timetable", mode: "contains", needle: "Room 204", interval_minutes: 30, enabled: true, last_status: "alert", checked: 7, changed: 300},
                {id: 1, name: "Release notes", url: "https://example.net/releases", mode: "change", needle: null, interval_minutes: 60, enabled: true, last_status: "changed", checked: 12, changed: 12},
            ].map(({checked, changed, ...w}) => ({...w, last_checked_at: ago(checked), next_check_at: ago(checked - w.interval_minutes),
                last_changed_at: changed && ago(changed), last_error: null, consecutive_failures: 0})),
            alerts: [
                alert(1, 1500, "service:aria2", "service", "warning", "Service unavailable: aria2", "The download service did not answer."),
                alert(2, 1497, "service:aria2", "service", "info", "Service unavailable: aria2", "The problem was resolved.", "resolved"),
                alert(3, 880, "quake:demo1", "earthquake", "warning", "Earthquake M 4.3: Romania", "128 km deep, at 45.61, 26.48."),
                alert(4, 420, "monitor:voice", "voice", "info", "⟁ GRID PULSE // 21:07", "NODE A70 · 3× ECHO · Δ12s"),
                alert(5, 236, "charger:unplugged", "charger", "warning", "Charger disconnected", "The server phone is no longer connected to power."),
                alert(6, 235, "device:1:screen", "device", "warning", "The phone screen was turned on", "Someone turned on the screen of the demo phone."),
                alert(7, 31, "honeypot:203.0.113.9", "honeypot", "critical", "Honeypot: decoy credentials used", "203.0.113.9 tried the username “svc_backup”."),
            ],
            alertSettings: {enabled: true, alert_server: true, alert_charger: true, alert_battery: true, alert_thermal: true, alert_storage: true, alert_services: true,
                battery_low_percent: 25, storage_warning_percent: 90, thermal_warning_c: 42, cooldown_minutes: 60, updated_at: ago(9000)},
            policy: {enabled: true, warning_temperature_c: 40, critical_temperature_c: 43, recovery_temperature_c: 37.5, stop_ai: true, stop_transmission: true, stop_aria2_on_critical: true, charge_limit_percent: null},
            services: {ai: false, transmission: true, aria2: true},
            keys: [{id: 1, name: "Laptop", created_at: ago(2000), last_used_at: ago(14)}],
        };
    }

    let state;
    try {
        state = JSON.parse(sessionStorage.getItem(KEY)) || invented();
    } catch {
        state = invented();
    }
    const save = () => {
        try {
            sessionStorage.setItem(KEY, JSON.stringify(state));
        } catch {
            // Storage is blocked or full: the demo simply forgets between pages.
        }
    };
    const newId = () => {
        state.next += 1;
        return state.next;
    };
    const users = {1: {id: 1, username: "demo", role: "admin", is_active: true}, 2: {id: 2, username: "alex", role: "user", is_active: true}};

    // --------------------------------------------------------------- sensors

    function reading(at) {
        const t = at / 1000;
        const busy = Math.max(0, wave(t, 47)) ** 3;
        const cpu = 24 + 9 * wave(t, 23) + 5 * wave(t, 7.3, 1) + 34 * busy + 2 * Math.random();
        const core = (i) => Math.max(1, Math.min(100, (i < 4 ? cpu * 1.45 : cpu * 0.45) + 14 * wave(t, 5 + i, i) + 6 * Math.random()));
        const download = 60_000 + 40_000 * Math.random() + 9 * MB * Math.max(0, wave(t, 61)) ** 2;
        return {
            at, uptime: 22 * 86400 + 19 * 3600 + Math.floor((at - now) / 1000),
            cpu: Math.round(cpu * 10) / 10, cores: Array.from({length: 8}, (_, i) => Math.round(core(i))),
            mhz: Array.from({length: 8}, (_, i) => Math.round((i < 6 ? 1000 : 1200) + 700 * Math.min(1, core(i) / 90))),
            gpu: {usage: Math.round(3 + 3 * wave(t, 31)), mhz: 290},
            heat: {cpu: Math.round((46 + cpu * 0.16 + wave(t, 90)) * 10) / 10, gpu: 43.1, battery: 30.6},
            net: {down: Math.round(download), up: Math.round(18_000 + download * 0.06 + 9_000 * Math.random())},
            ram: {used: 2.42e9 + 6e7 * wave(t, 140), total: 5.8e9}, disk: {available: true, used_percent: 46.4, free_bytes: 63.5e9, total_bytes: 118.3e9, used_bytes: 54.8e9},
            battery: {percent: 77, status: "Charging", watts: Math.round((4.2 + 0.4 * wave(t, 17)) * 10) / 10},
        };
    }

    function history(hours) {
        const count = 360;
        return Array.from({length: count}, (_, i) => {
            const minutes = hours * 60 * (1 - i / (count - 1));
            const t = -minutes;
            const load = 26 + 7 * wave(t, 37) + 4 * wave(t, 11) + 40 * Math.max(0, wave(t, 410, 2)) ** 6 + 5 * Math.random();
            return {recorded_at: ago(minutes), cpu_usage_percent: load, gpu_usage_percent: Math.max(0, 14 * wave(t, 190) - 9), battery_temperature_c: 29.5 + 1.6 * wave(t, 300) + load * 0.02,
                cpu_temperature_c: 41 + load * 0.42 + wave(t, 60), gpu_temperature_c: 39 + load * 0.3};
        });
    }

    function systemStatus() {
        const row = (label, value) => ({label, value});
        const service = (id, name, health, summary, ...metrics) => ({id, name, state: health, summary, metrics, impact: "warning"});
        const optional = (id, name, on, summary, version) => (state.services[id]
            ? service(id, name, "healthy", summary, row("Version", version))
            : service(id, name, "idle", "Stopped on purpose to save resources."));
        return {
            generated_at: new Date().toISOString(), overall: "healthy", summary: "All checked services are working normally.",
            services: [
                service("web", "Web server", "healthy", "The Rust server responds on its own, without Python.", row("Device uptime", "22d 19h"), row("Memory", "9.8 MB")),
                service("database", "Database", "healthy", "SQLite is accessible and accepts queries.", row("Size", "428.0 KB"), row("Check", "1 ms")),
                service("storage", "Storage", "healthy", "There is enough free space.", row("Free", "59.1 GB"), row("Used", "46.4%")),
                service("memory", "Memory", "healthy", "Available memory is within normal limits.", row("Available", "3.1 GB"), row("Total RAM", "5.4 GB")),
                service("battery", "Battery and temperature", "healthy", "The battery temperature is normal.", row("Charging", "77%"), row("Temperature", "30.6 °C")),
                service("backup", "Backup", "healthy", "The latest backup is recent.", row("Latest", "9h ago"), row("Backups kept", "7")),
                optional("aria2", "aria2", true, "The download service is connected.", "1.37.0"),
                optional("transmission", "Transmission", true, "The BitTorrent service is connected.", "4.1.3"),
                state.ai.online ? service("ai", "Local AI", "healthy", "The model is loaded.", row("Model", "Qwen2.5 3B"))
                    : service("ai", "Local AI", "idle", "The model is stopped to save resources.", row("Model ready", "Qwen2.5 3B")),
                service("adguardhome", "AdGuard Home", "healthy", "Network DNS filtering is active.", row("DNS", "Online")),
                service("monitor", "Monitor Android", "healthy", "The Android app is armed and communicating with the server.", row("Recording", "Video")),
                service("supervisor", "Autostart and watchdog", "healthy", "The services are supervised automatically.", row("Last check", "just now")),
            ],
        };
    }

    // --------------------------------------------------------------- answers

    class Refused extends Error {
        constructor(status, message) {
            super(message);
            this.status = status;
        }
    }
    const NOT_HERE = "This is a demo in your browser: there is no phone behind it.";
    const refuse = (status, message = NOT_HERE) => {
        throw new Refused(status, message);
    };
    const parentOf = (path) => (path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "");
    const nameOf = (path) => path.slice(path.lastIndexOf("/") + 1);

    function listFiles(owner, path) {
        const all = state.files[owner];
        if (path && !all.some((e) => e.path === path && e.type === "folder")) {
            refuse(404, "Folder not found");
        }
        const entries = all.filter((e) => parentOf(e.path) === path).map((e) => ({...e, name: nameOf(e.path)}))
            .sort((a, b) => (a.type === b.type ? a.name.localeCompare(b.name) : a.type === "folder" ? -1 : 1));
        return {count: entries.length, entries, parent_path: path ? parentOf(path) : null, path, owner: users[owner]};
    }

    function addFile(owner, folder, name, size) {
        const path = folder ? `${folder}/${name}` : name;
        if (state.files[owner].some((e) => e.path === path)) {
            refuse(409, "File already exists");
        }
        state.files[owner].push({path, type: "file", size_bytes: size, modified_at: new Date().toISOString()});
        return {name, path, type: "file", size_bytes: size};
    }

    function changeEntry(owner, path, name) {
        const all = state.files[owner];
        if (!all.some((e) => e.path === path)) {
            refuse(404, "File or folder not found");
        }
        if (name === undefined) {
            state.files[owner] = all.filter((e) => e.path !== path && !e.path.startsWith(`${path}/`));
            return {deleted: nameOf(path), path};
        }
        const next = parentOf(path) ? `${parentOf(path)}/${name}` : name;
        if (all.some((e) => e.path === next)) {
            refuse(409, "A file or folder already has this name");
        }
        for (const entry of all) {
            if (entry.path === path || entry.path.startsWith(`${path}/`)) {
                entry.path = next + entry.path.slice(path.length);
            }
        }
        return {old_path: path, path: next, name};
    }

    function vault(owner, method, rest, query, body) {
        if (rest === "/files" && method === "GET") {
            return listFiles(owner, query.get("path") || "");
        }
        if (rest === "/folders" && method === "POST") {
            const path = body.path ? `${body.path}/${body.name}` : body.name;
            if (state.files[owner].some((e) => e.path === path)) {
                refuse(409, "A file or folder already has this name");
            }
            state.files[owner].push({path, type: "folder", modified_at: new Date().toISOString()});
            return {name: body.name, path, type: "folder"};
        }
        const [, kind, path] = rest.match(/^\/(files|folders|entries)\/(.+)$/) || [];
        if (!kind) {
            return refuse(404, "Not found");
        }
        if (method === "GET") {
            return new Blob([`“${nameOf(path)}” is an invented file of the CloudInBuzunar demo.\n`], {type: "text/plain"});
        }
        return changeEntry(owner, path, method === "PATCH" ? body.name : undefined);
    }

    function downloads() {
        for (const item of state.downloads) {
            const seconds = (Date.now() - item.since) / 1000;
            item.since = Date.now();
            if (item.status === "active") {
                item.done = Math.min(1, item.done + item.speed * seconds / item.total_bytes);
                if (item.done >= 1) {
                    item.status = item.engine === "aria2" ? "complete" : "seeding";
                }
            }
        }
        const shown = state.downloads.filter((d) => d.engine === "aria2" || state.transmission).map((d) => ({
            gid: d.gid, engine: d.engine, name: d.name, status: d.status, total_bytes: d.total_bytes, completed_bytes: Math.round(d.total_bytes * d.done),
            progress: Math.round(d.done * 1000) / 10, download_speed: d.status === "active" ? Math.round(d.speed * (0.9 + 0.2 * Math.random())) : 0,
            upload_speed: ["active", "seeding"].includes(d.status) ? d.up : 0, error_message: "", upload_ratio: d.ratio, peers_connected: d.peers,
        }));
        return {count: shown.length, downloads: shown, services: {aria2: "connected", transmission: state.transmission ? "connected" : "stopped"},
            transmission: {enabled: state.transmission, online: state.transmission}};
    }

    function aiStatus() {
        const quality = state.ai.mode === "quality";
        return {online: state.ai.online, sleeping: !state.ai.online, auto_start: true, can_manage: true, mode: state.ai.mode, model: `Qwen2.5 ${quality ? "3B" : "1.5B"} Instruct Q4_K_M`,
            pid: null, idle_seconds: state.ai.online ? 0 : null, idle_timeout_minutes: 15, last_activity_at: null,
            available_models: [{mode: "rapid", label: "Fast · 1.5B", description: "Faster answers and low resource usage."},
                {mode: "quality", label: "Quality · 3B", description: "Better answers, but generated more slowly."}]};
    }

    const ANSWERS = [
        [/rust|garbage|python/i, "The server is written in Rust. It started in Python and was replaced piece by piece while it stayed online, with 659 side-by-side checks. The gain that matters on a phone: about nine times less background CPU and no garbage collector."],
        [/phone|hardware|a70|battery/i, "The real server is a Samsung Galaxy A70 from 2019, plugged in on a shelf. A thermal guard pauses heavy work when it gets warm, and the battery is kept between 60 and 80 percent."],
        [/private|privacy|secur|safe/i, "Files, messages and recordings stay on the phone. Outside the house it is reachable only through a private VPN, messages are encrypted on disk, and a honeypot reports anyone who pokes around."],
        [/hello|hi\b|hey|salut/i, "Hello! I am the demo stand-in for the local model. Ask me about Rust, privacy or the phone this runs on."],
    ];

    function monitorRecordings() {
        const list = state.recordings.map((r) => ({
            id: r.id, mode: r.mode, camera_facing: r.mode === "video" ? "environment" : null, container: "mp4", play_url: `/api/monitor/recordings/${r.id}`,
            started_at: ago(r.start), ended_at: ago(r.start - 1), size_bytes: r.mode === "video" ? 4.1 * MB : 0.5 * MB, speech_status: "complete",
            speech_events: r.voices.map(([start]) => start), transcript_status: "complete",
            voices: r.voices.map(([start, end, text]) => (text ? {start, end, text} : {start, end, unclear: true})),
        }));
        return {count: list.length, size_bytes: list.reduce((sum, r) => sum + r.size_bytes, 0), recordings: list};
    }

    function resources() {
        const process = (name, pid, cpu, ram, days, id = "other") => ({name, pid, cpu_percent: cpu, device_cpu_percent: cpu / 8, ram_percent: ram, rss_bytes: ram * 5.8e7, service_id: id, uptime_seconds: days * 86400});
        const managed = (id, name, impact) => ({id, name, impact, enabled: state.services[id], running: state.services[id]});
        return {
            generated_at: new Date().toISOString(),
            processes: [process("cloud-server", 4120, 1.2, 0.17, 6), process("transmission-daemon", 4310, 3.4, 0.9, 6, "transmission"), process("aria2c", 4302, 5.8, 0.4, 6, "aria2"),
                process("caddy", 4188, 0.6, 0.8, 6), process("AdGuardHome", 4201, 0.9, 1.6, 6), process("vaultwarden", 4240, 0.1, 0.5, 6), process("sshd", 3990, 0, 0.1, 22), process("bash", 4015, 0.2, 0.1, 22)],
            process_note: "Invented for the demo. Process CPU uses the top convention: one busy core = 100%.",
            android_cpu: {available: true, note: "Invented for the demo.", processes: [{name: "camera provider", pid: 817, cpu_percent: 31}, {name: "system_server", pid: 1544, cpu_percent: 6.5}, {name: "mediaserver", pid: 1197, cpu_percent: 5}, {name: "surfaceflinger", pid: 702, cpu_percent: 1.4}]},
            managed_services: [managed("ai", "Local AI", "Stopping it frees the most RAM and CPU."), managed("transmission", "Transmission", "Stopping it interrupts downloading and seeding."),
                managed("aria2", "aria2", "Stopping it interrupts the active aria2 downloads.")],
        };
    }

    function power() {
        const live = reading(Date.now());
        return {
            battery: {available: true, percentage: 77, status: "Charging", temperature_c: live.heat.battery, health: "Good", power_w: live.battery.watts, voltage_v: 4.127, current_a: 1.02,
                health_percent: 94.2, full_capacity_ah: 4.24, cycle_count: 212, technology: "Li-ion", charge_control: {supported: false, allowed_limits: [80, 85, 100], current_limit_percent: null, note: "The demo has no battery to control."}},
            thermal: {available: true, cpu_temperature_c: live.heat.cpu, gpu_temperature_c: live.heat.gpu, skin_temperature_c: 33.4, severity: 0, severity_label: "No throttling",
                sensors: [["cpu-0", 47.1], ["cpu-1", 48.4], ["cpu-6", 51.2], ["gpu", 43.1], ["battery", 30.6], ["skin", 33.4]].map(([name, temperature_c]) => ({name, temperature_c}))},
            guardian: {level: state.policy.enabled ? "normal" : "disabled", message: "Temperatures are within normal limits.", suspended_services: [], last_error: null, checked_at: ago(0.5)},
            policy: state.policy,
        };
    }

    function honeypot() {
        const event = (id, minutes, ip, kind, method, target, agent, username = "") => ({id, created_at: ago(minutes), ip, kind, method, target, agent, username});
        const events = [event(6, 31, "203.0.113.9", "canary", "POST", "/api/auth/login", "python-requests/2.32", "svc_backup"), event(5, 32, "203.0.113.9", "file", "GET", "/.env", "python-requests/2.32"),
            event(4, 190, "198.51.100.7", "login", "GET", "/phpmyadmin/", "Mozilla/5.0"), event(3, 190, "198.51.100.7", "login", "GET", "/wp-login.php", "Mozilla/5.0"),
            event(2, 610, "192.0.2.44", "ssh", "SSH", "port 2222", "SSH-2.0-Go"), event(1, 2900, "192.0.2.44", "file", "GET", "/.git/config", "zgrab/0.x")];
        return {enabled: true, last_24_hours: 5, last_7_days: 6, addresses_7_days: 3, events, ports: [], sources: [{ip: "203.0.113.9", count: 2}, {ip: "198.51.100.7", count: 2}, {ip: "192.0.2.44", count: 2}]};
    }

    /** An invented room at one moment: warmer in the evening, aired in the morning, lit when somebody is there. */
    function roomAt(at) {
        const when = new Date(at * 1000);
        const hour = when.getHours() + when.getMinutes() / 60;
        const day = at / 86_400;
        const small = (period, phase) => wave(at / 3600, period, phase);
        const aired = hour > 8 && hour < 10 ? Math.sin((hour - 8) / 2 * Math.PI) : 0;
        const cooking = hour > 18.5 && hour < 20 ? Math.sin((hour - 18.5) / 1.5 * Math.PI) : 0;
        const sun = Math.max(0, Math.sin((hour - 7.5) / 9.5 * Math.PI)) * (hour > 7.5 && hour < 17 ? 1 : 0);
        const lamp = hour >= 17 && hour < 23.4 ? 130 : 0;
        const awake = hour > 7.2 && hour < 8.4 || lamp > 0;
        const noise = 31 + 1.5 * small(1.3, 0) + (awake ? 15 + 6 * small(0.8, 1) : 0);
        return [
            at,
            21.6 + 1.1 * Math.sin((hour - 13) / 24 * 2 * Math.PI) - 2.6 * aired + 0.25 * small(3.1, 1) + 0.6 * wave(day, 11),
            46 + 4 * wave(day, 5.3) + 2 * small(7, 2) - 7 * aired + 6 * cooking,
            1009 + 9 * wave(day, 6.4, 1) + 3 * wave(day, 2.3),
            52_000 + 9_000 * wave(day, 3.7) + 26_000 * aired - 30_000 * cooking + 2_500 * small(2.2, 0),
            Math.max(0, 1_400 * sun * (0.75 + 0.25 * small(1.7, 1)) + lamp * (0.96 + 0.04 * small(0.7, 0)) + 4),
            Math.max(28, 97 + 2 * wave(day, 1.5) - 45 * Math.max(0, wave(day, 9, 2)) ** 3),
            noise,
            noise + 6 + 5 * Math.abs(small(0.9, 2)) + (awake ? 9 * Math.abs(small(0.37, 1)) : 0),
        ].map((value, index) => index ? Math.round(value * [1, 100, 10, 10, 1, 1, 1, 10, 10][index]) / [1, 100, 10, 10, 1, 1, 1, 10, 10][index] : value);
    }

    function room(from, to) {
        const seconds = Date.now() / 1000;
        const first = Math.floor(now / 1000) - 240 * 86_400;
        const step = (Math.floor((to - from) / 360 / 60) + 1) * 60;
        const points = [];
        for (let at = Math.ceil(Math.max(from, first) / step) * step; at < Math.min(to, seconds); at += step) {
            points.push(roomAt(at));
        }
        const [, temperature, humidity, pressure, gas, light, battery, sound, loudest] = roomAt(seconds);
        const last = {at: Math.floor(seconds) - Math.floor(seconds) % 10, number: 1, uptime: 86_400, usb: true, temperature: Math.round(temperature * 10) / 10, humidity: Math.round(humidity),
            pressure, gas, light: [light, light, light, 0], battery_mv: 4080, battery, sound, loudest};
        const ratio = Math.round(gas / 520) / 100;
        return {now: Math.floor(seconds), step, first, points, last, rssi: -58 - Math.floor(4 * Math.random()), contact_at: last.at, online: true,
            air: {state: ratio < 0.6 ? "worse" : ratio > 1.5 ? "better" : "usual", ratio, usual: 52_000}, calibrated: {usb: true, battery: true},
            alerts: state.room.alerts, drawer: state.room.drawer, events: roomEvents(from, Math.min(to, seconds)), ...roomShakes()};
    }

    /** The invented earthquake is the one of the EMSC list on the Status page; a washing machine shakes only the phone. */
    function roomShakes() {
        const quake = now - 880 * 60_000;
        const shake = (id, source, at_ms, seconds, horizontal, vertical, felt = null) => ({id, source, at_ms, duration_ms: seconds * 1000, horizontal, vertical, wave: true, quake: felt});
        return {
            quakes: [{id: 1, at_ms: quake + 41_000, state: "confirmed", emsc: {id: "demo", magnitude: 4.3, region: "Romania", at: quake / 1000}}],
            shakes: [shake(4, "phone", now - 190 * 60_000, 60, 6.4, 9.1), shake(3, "node", quake + 58_000, 9, 21.3, 8.2, 1), shake(2, "phone", quake + 41_000, 31, 14.8, 6.9, 1), shake(1, "node", now - 2_900 * 60_000, 3, 33.5, 60.2)],
        };
    }

    function shakeWave(id) {
        const {shakes} = roomShakes();
        const shake = shakes.find((one) => one.id === id);
        if (!shake) return refuse(404, "There is no recording of this vibration.");
        const [rate, before] = [50, 250];
        const count = before + Math.min(40, shake.duration_ms / 1000 + 3) * rate;
        const axis = (strongest, phase) => Array.from({length: count}, (_, index) => {
            const t = (index - before) / rate;
            const small = 2 * Math.sin(index * 12.9898 + phase * 78.233) * Math.cos(index * 4.1 + phase);
            // Weak first waves, then the strong ones, fading away.
            const swell = t < 0 ? 0 : id === 4 ? 0.8 : (t < 6 ? 0.2 : Math.exp(-(t - 6) / 8)) * Math.min(1, t * 2);
            return Math.round(10 * strongest * swell * (0.6 * Math.sin(t * 9.4 + phase) + 0.4 * Math.sin(t * 15.1 + 2 * phase)) + small);
        });
        return {source: shake.source, at_ms: shake.at_ms, rate, before, tenths_mg: [axis(shake.horizontal, 0.4), axis(shake.horizontal * 0.7, 1.9), axis(shake.vertical, 3.1).map((value) => value + 10_000)]};
    }

    /** Every invented evening: the lamp, somebody borrowing the headphones. */
    function roomEvents(from, to) {
        const found = [];
        const midnight = new Date(now);
        midnight.setHours(0, 0, 0, 0);
        for (let back = 0; back < 40 && found.length < 40; back += 1) {
            const day = midnight.getTime() / 1000 - back * 86_400;
            const at = (hour, kind, data = {}) => found.push({at: Math.round(day + hour * 3600), kind, data});
            at(23.4, "light_off", {before: 131, after: 4});
            at(20.61, "drawer_closed", {name: "Headphones"});
            at(20.58, "drawer_open", {name: "Headphones"});
            if (back % 5 === 1) at(17.2, "moved");
            if (back % 3 === 0) at(19.4, "loud", {strongest: 81.3, usual: 44.8, seconds: 1.6});
            if (back % 2 === 0) at(18.3, "voice", {percent: 96, level: 58.4});
            at(17, "light_on", {before: 6, after: 133});
        }
        return found.filter((event) => event.at >= from && event.at < to).slice(0, 80);
    }

    function earthquakes() {
        const quake = (minutes, region, magnitude, depth_km, latitude, longitude, alert = false) => ({time: ago(minutes), region, magnitude, depth_km, latitude, longitude, alert});
        return {enabled: true, updated_at: ago(0.6), alert_from: 4, earthquakes: [quake(95, "Romania", 3.1, 112, 45.55, 26.41), quake(880, "Romania", 4.3, 128, 45.61, 26.48, true),
            quake(2600, "Black Sea", 3.4, 12, 43.9, 28.9), quake(5200, "Bulgaria", 3.0, 9, 42.1, 24.8)]};
    }

    function backups() {
        return Array.from({length: 5}, (_, i) => {
            const made = new Date(now - i * 86_400_000);
            made.setUTCHours(1, 30, 0, 480);
            const created = made.getTime() > now ? new Date(made.getTime() - 86_400_000) : made;
            return {name: `cloud-in-buzunar-${created.toISOString().slice(0, 10).replaceAll("-", "")}T013000480Z.tar.gz`, created_at: created.toISOString(), modified_at: created.toISOString(),
                size_bytes: (46.9 - i * 0.3) * MB, checksum_available: true, message_encryption_key_included: true, uploads_included: true};
        });
    }

    function handle(method, path, query, body) {
        let found;
        const is = (verb, pattern) => {
            found = method === verb && (typeof pattern === "string" ? path === pattern && [] : path.match(pattern));
            return Boolean(found);
        };
        if (is("GET", "/api/auth/me")) return {user: users[1]};
        if (path.startsWith("/api/auth/")) return refuse(400, "Signing in and out is switched off in the demo.");
        if (is("GET", "/api/admin/vaults")) return {count: 2, vaults: [2, 1].map((id) => ({user: users[id], entry_count: listFiles(id, "").count}))};
        if ((found = path.match(/^\/api\/admin\/vaults\/(\d+)(\/.*)$/))) return vault(Number(found[1]), method, found[2], query, body);
        if (/^\/api\/(files|folders|entries)(\/|$)/.test(path)) return vault(1, method, path.slice(4), query, body);
        if (is("GET", "/api/admin/registrations")) return {count: state.registrations.length, registrations: state.registrations};
        if ((found = path.match(/^\/api\/admin\/registrations\/(\d+)/))) {
            state.registrations = state.registrations.filter((r) => r.id !== Number(found[1]));
            return {ok: true};
        }
        if (is("GET", "/api/shares")) return {count: state.shares.length, shares: state.shares};
        if (is("POST", "/api/shares")) {
            const id = newId();
            const share = {id, owner: users[1], created_by: "demo", file_name: nameOf(body.path), expires_at: new Date(Date.now() + body.expiry_hours * 3_600_000).toISOString(),
                max_downloads: body.max_downloads, download_count: 0, created_at: new Date().toISOString(), last_downloaded_at: null, revoked: false, expired: false, exhausted: false};
            state.shares.unshift(share);
            return {...share, share, url: `${location.pathname}#a-link-made-in-the-demo`};
        }
        if (is("DELETE", /^\/api\/shares\/(\d+)$/)) {
            state.shares.find((s) => s.id === Number(found[1])).revoked = true;
            return {ok: true};
        }

        if (is("GET", "/api/messages/unread")) return {unread_count: state.messages.filter((m) => !m.read).length};
        if (is("GET", "/api/messages/contacts")) {
            const last = state.messages[state.messages.length - 1];
            return {count: 1, contacts: [{...users[2], last_message: last.content, last_message_at: last.created_at, unread_count: state.messages.filter((m) => !m.read).length}]};
        }
        const shown = (m) => ({id: m.id, content: m.content, created_at: m.created_at, is_mine: m.sender_id === 1, sender_id: m.sender_id, recipient_id: 3 - m.sender_id, read_at: m.created_at});
        if (is("GET", /^\/api\/messages\/conversations\/\d+$/)) {
            const after = Number([...query.values()][0]) || 0;
            state.messages.forEach((m) => {
                m.read = true;
            });
            return {contact: users[2], messages: state.messages.filter((m) => m.id > after).map(shown)};
        }
        if (is("POST", /^\/api\/messages\/conversations\/\d+$/)) {
            const sent = {id: newId(), sender_id: 1, content: body.content, created_at: new Date().toISOString(), read: true};
            state.messages.push(sent);
            window.setTimeout(() => {
                state.messages.push({id: newId(), sender_id: 2, content: "This is an automatic demo reply. On the real server every message is encrypted before it is stored.", created_at: new Date().toISOString(), read: false});
                save();
            }, 2500);
            return {message: shown(sent)};
        }

        if (is("GET", "/api/ai/status")) return aiStatus();
        if (is("GET", "/api/ai/history")) return {messages: state.chat};
        if (is("DELETE", "/api/ai/history")) {
            state.chat = [];
            return {deleted: true};
        }
        if (is("POST", "/api/ai/model")) {
            state.ai = {mode: body.mode, online: true};
            return aiStatus();
        }
        if (is("POST", "/api/ai/facts")) {
            const romanian = /[ăâîșț]|\b(ce|cine|azi|ieri|e|a)\b/i.test(body.message);
            const time = (minutes) => new Date(now - minutes * 60_000).toLocaleTimeString("en-GB", {hour: "2-digit", minute: "2-digit"});
            const place = (minutes) => `day.html#${new Date(now - minutes * 60_000 - new Date().getTimezoneOffset() * 60_000).toISOString().slice(0, 16)}`;
            const title = new Date().toLocaleDateString(romanian ? "ro-RO" : "en-GB", {weekday: "long", day: "numeric", month: "long", year: "numeric"});
            const lines = romanian
                ? [["Serverul merge normal, toate serviciile verificate răspund.", "status.html"], ["Voci: 3 conversații."], [`${time(33)}: „Did you water the plants?”`, place(33)],
                    [`${time(235)}: cineva a aprins ecranul telefonului`, place(235)], [`${time(236)}: telefonul a fost scos din priză`, place(236)], ["Poze: 3.", "photos.html"]]
                : [["The server works normally; all checked services answer.", "status.html"], ["Voices: 3 conversations."], [`${time(33)}: “Did you water the plants?”`, place(33)],
                    [`${time(235)}: someone turned on the phone screen`, place(235)], [`${time(236)}: the phone was unplugged`, place(236)], ["Photos: 3.", "photos.html"]];
            return {language: romanian ? "ro" : "en", title, lines: lines.map(([text, link = null]) => ({text, link}))};
        }
        if (is("POST", "/api/ai/ask")) {
            state.ai.online = true;
            return new Blob([/[ăâîșț]|\b(ce|cine|azi|ieri|e|a)\b/i.test(body.message)
                ? "Azi serverul a mers normal. S-a vorbit despre udatul plantelor, iar cineva a scos telefonul din priză și i-a aprins ecranul."
                : "The server worked normally today. Someone talked about watering the plants, and the phone was unplugged and its screen turned on."]);
        }
        if (is("POST", "/api/ai/chat")) {
            const [, text] = ANSWERS.find(([pattern]) => pattern.test(body.message)) || [null, "The demo has no language model, so I only know a few answers. On the phone, Qwen2.5 runs locally through llama.cpp and answers anything. Try asking about Rust, privacy or the phone."];
            const at = () => new Date().toISOString();
            const message = {role: "assistant", content: text, created_at: at()};
            state.chat.push({role: "user", content: body.message, created_at: at()}, message);
            state.ai.online = true;
            return {message, usage: {tokens_per_second: 7.4}};
        }

        if (is("GET", "/api/downloads")) return downloads();
        if (is("POST", "/api/downloads/transmission/service")) {
            state.transmission = state.services.transmission = Boolean(body.enabled ?? !state.transmission);
            return {enabled: state.transmission, online: state.transmission, message: state.transmission ? "Transmission was started." : "Transmission was stopped."};
        }
        if (method === "POST" && ["/api/downloads", "/api/downloads/torrent"].includes(path)) {
            const link = String(body?.url || "example.torrent");
            state.downloads.unshift({gid: `n${newId()}`, engine: link.startsWith("http") ? "aria2" : "transmission", name: decodeURIComponent(link.split(/[?&]/)[0].split("/").pop() || "download").slice(0, 80) || "download",
                status: "active", total_bytes: 420 * MB, done: 0, speed: 9.2 * MB, up: 0, ratio: 0, peers: 12, since: Date.now()});
            return {gid: "demo", message: "The download was added."};
        }
        if ((found = path.match(/^\/api\/downloads(?:\/transmission)?\/([^/]+)(?:\/(\w+))?$/))) {
            const item = state.downloads.find((d) => d.gid === found[1]) || refuse(404, "Download not found");
            downloads();
            if (method === "DELETE" || found[2] === "remove") {
                state.downloads = state.downloads.filter((d) => d !== item);
            } else {
                item.status = /pause|stop/.test(found[2]) ? "paused" : item.done >= 1 ? "seeding" : "active";
            }
            return {ok: true};
        }

        if (is("GET", "/api/media")) return {count: query.get("owner_id") === "2" ? 0 : state.media.length, files: query.get("owner_id") === "2" ? [] : state.media};
        if (is("DELETE", /^\/api\/media\/(.+)$/)) {
            state.media = state.media.filter((m) => m.path !== found[1]);
            return {deleted: found[1]};
        }
        if (is("GET", "/api/day")) {
            const [from, to] = [Number(query.get("from")), Number(query.get("to"))];
            const inside = (at) => at >= from && at < to;
            const recordings = [];
            // The same short films, as if the monitor had recorded since two days ago, with a pause for lunch.
            for (let at = Math.floor(now / 1000) - 2 * 86400, id = 0; at < now / 1000 - 600; at += 600, id += 1) {
                const hour = new Date(at * 1000).getHours();
                if (at + 50 > from && at < to && hour !== 12) {
                    const source = state.recordings[id % 11 === 4 ? 0 : id % 17 === 9 ? 2 : 1];
                    recordings.push({id: at, mode: "video", start: at, end: at + 600, play_url: "/api/monitor/recordings/1",
                        voices: hour > 6 && hour < 23 ? source.voices.map(([start, end, text]) => ({start, end, text})) : []});
                }
            }
            const alerts = state.alerts.map((a) => ({...a, type: a.event_type, at: Date.parse(a.created_at) / 1000})).filter((a) => a.category !== "voice" && inside(a.at))
                .map((a) => ({...a, touched: /^device:.*:(screen|movement)$/.test(a.alert_key), photo: /:screen$/.test(a.alert_key)}));
            const photos = state.media.filter((m) => m.media_type !== "audio" && inside(m.modified_at)).map((m) => ({path: m.path, film: m.media_type === "video", modified_at: Math.floor(m.modified_at), at: m.modified_at}));
            return {recordings, alerts, photos, first: now / 1000 - 2 * 86400};
        }
        if (is("POST", "/api/search")) {
            const fold = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
            const words = fold(body?.query || "").split(/\s+/).filter(Boolean);
            const has = (text) => words.every((word) => fold(text).includes(word));
            const day = (seconds) => new Date(seconds * 1000);
            const dates = (m) => `${m.name} ${day(m.modified_at).toLocaleDateString("en-GB", {day: "numeric", month: "long", year: "numeric"})} ${day(m.modified_at).toLocaleDateString("ro-RO", {month: "long"})}`;
            const link = encodeURIComponent;
            const groups = [
                ["photos", state.media.filter((m) => m.media_type !== "audio" && has(dates(m))).map((m) => ({title: m.name, film: m.media_type === "video", day: day(m.modified_at).toISOString().slice(0, 10),
                    size_bytes: m.size_bytes, picture: `/api/media-thumbnails/${m.name}`, link: `photos.html#photo=${link(m.path)}`}))],
                ["albums", state.albums.filter((a) => has(a.name)).map((a) => ({title: a.name, link: `photos.html#album-${a.id}`}))],
                ["files", state.files[1].filter((f) => has(f.path)).map((f) => ({title: f.path.split("/").pop(), detail: f.path.split("/").slice(0, -1).join("/"), folder: f.type === "folder",
                    size_bytes: f.size_bytes, link: `index.html#file=${link(f.path)}`}))],
                ["music", state.media.filter((m) => m.media_type === "audio" && has(m.name)).map((m) => ({title: m.name, size_bytes: m.size_bytes, link: `/api/media/${link(m.path)}`}))],
                ["messages", state.messages.filter((m) => has(m.content)).map((m) => ({title: "alex", mine: m.sender_id === 1, text: m.content, when: m.created_at, link: `messages.html#contact-2-message-${m.id}`})).reverse()],
                ["voices", state.recordings.flatMap((r) => r.voices.filter((v) => v[2] && has(v[2])).map(([start, , text]) => ({title: r.mode === "video" ? "Video recording" : "Audio recording", text,
                    when: ago(r.start), link: `monitor.html#recording-${r.id}-${Math.floor(start)}`})))],
                ["ai", state.chat.filter((c) => has(c.content)).map((c) => ({title: c.role === "user" ? "You" : "Local AI", text: c.content, when: c.created_at, link: "ai.html"}))],
            ];
            return {groups: groups.filter(([, items]) => items.length).map(([kind, items]) => ({kind, total: items.length, items}))};
        }
        if (is("GET", "/api/photos")) return {photos: state.media.filter((m) => m.media_type !== "audio").map(demoPhoto)};
        if (is("GET", "/api/albums")) return {albums: state.albums.map(demoAlbum)};
        if (is("POST", "/api/albums")) {
            if (!body?.name?.trim()) return refuse(400, "Give the album a name of at most 80 characters.");
            state.albums.unshift({id: newId(), name: body.name.trim(), paths: body.photos || [], created_at: ago(0), share: null});
            return demoAlbum(state.albums[0]);
        }
        if (method !== "GET" && /^\/api\/albums\/\d+\/share$/.test(path)) return refuse(403, "The demo has no server, so its links would lead nowhere.");
        if (path.endsWith("/zip")) return refuse(403, "Downloading is switched off in the demo.");
        if (path.startsWith("/api/albums/")) {
            const entry = state.albums.find((a) => a.id === Number(path.split("/")[3]));
            if (!entry) return refuse(404, "Album not found");
            if (method === "DELETE") {
                state.albums = state.albums.filter((a) => a !== entry);
                return {deleted: entry.id};
            }
            entry.name = body?.name?.trim() || entry.name;
            entry.cover = body?.cover || entry.cover;
            entry.paths = [...new Set([...entry.paths, ...(body?.add || [])])].filter((p) => !(body?.remove || []).includes(p));
            return {...demoAlbum(entry), photos: demoPhotos(entry)};
        }
        if (path.startsWith("/api/media")) return refuse(403, "Uploading media is switched off in the demo.");

        if (is("GET", "/api/monitor/status")) {
            return {active: false, armed: true, camera_facing: "environment", desired_state: "armed", recording: state.recording, source: users[1], source_error: null, source_state: "armed",
                source_updated_at: new Date().toISOString(), speaker_only: false, speaker_supported: true};
        }
        if (is("GET", "/api/monitor/recordings")) return monitorRecordings();
        if (is("POST", "/api/monitor/recordings/control")) {
            state.recording = {...state.recording, desired_mode: body.mode, actual_mode: body.mode, retention_hours: body.retention_hours, camera_facing: body.camera_facing};
            return state.recording;
        }
        if (is("DELETE", /^\/api\/monitor\/recordings\/(\d+)$/)) {
            state.recordings = state.recordings.filter((r) => r.id !== Number(found[1]));
            return {deleted: true};
        }
        if (is("POST", "/api/monitor/devices/pairing-code")) return {code: "DEMO-2026", expires_in_seconds: 300};
        if (path.startsWith("/api/monitor/")) return refuse(409, `${NOT_HERE} Play one of the recordings instead.`);

        if (path.startsWith("/api/mirror/")) return refuse(403, "The demo has no phone behind it. On your own server, the phone's live screen opens here.");
        if (is("GET", "/api/robot")) {
            const at = Math.floor(now / 1000);
            const battery = Array.from({length: 288}, (_, i) => [at - (287 - i) * 300, Math.round(i < 110 ? 96 - i * 0.55 : Math.min(100, 36 + (i - 110) * 1.1)), Number(i >= 110)]);
            return {paired: true, paired_at: at - 9 * 86400, seen_at: at, online: true, status: null, battery, now: at};
        }
        if (path.startsWith("/api/robot/")) return refuse(409, "The demo has no robot behind it. On your own server, its key is made here.");
        if (is("GET", "/api/watchers")) return {watchers: state.watchers};
        if (is("POST", "/api/watchers")) {
            const watcher = {last_status: "never", last_checked_at: null, next_check_at: new Date().toISOString(), last_changed_at: null, last_error: null, consecutive_failures: 0, ...body, id: newId()};
            state.watchers.unshift(watcher);
            return watcher;
        }
        if ((found = path.match(/^\/api\/watchers\/(\d+)(?:\/(\w+))?$/))) {
            const watcher = state.watchers.find((w) => w.id === Number(found[1])) || refuse(404, "Watcher not found");
            if (method === "DELETE") {
                state.watchers = state.watchers.filter((w) => w !== watcher);
            } else if (found[2] === "check") {
                watcher.last_checked_at = new Date().toISOString();
                watcher.next_check_at = new Date(Date.now() + watcher.interval_minutes * 60_000).toISOString();
                watcher.last_status = watcher.last_status === "never" ? "ok" : watcher.last_status;
            } else {
                Object.assign(watcher, body);
            }
            return {...watcher, ok: true};
        }

        if (is("GET", "/api/system/status")) return systemStatus();
        if (is("GET", "/api/system/resources")) return resources();
        if (is("POST", /^\/api\/system\/resources\/services\/(\w+)$/)) {
            state.services[found[1]] = body.enabled;
            if (found[1] === "transmission") state.transmission = body.enabled;
            if (found[1] === "ai") state.ai.online = body.enabled;
            return {ok: true};
        }
        if (is("GET", "/api/system/power")) return power();
        if (is("POST", "/api/system/power/policy")) {
            state.policy = {...state.policy, ...body};
            return state.policy;
        }
        if (is("GET", "/api/system/history")) return {hours: Number(query.get("hours")), metrics: history(Number(query.get("hours")) || 24)};
        if (is("GET", "/api/system/alerts")) return {alerts: state.alerts, active_alerts: [], settings: state.alertSettings};
        if (is("POST", "/api/system/alerts/check")) return {active_alerts: []};
        if (is("POST", "/api/system/alerts/settings")) {
            state.alertSettings = {...state.alertSettings, ...body};
            return {settings: state.alertSettings, message: "The alert settings were saved in this browser tab."};
        }
        if (is("POST", "/api/system/alerts/test")) {
            raise("test:manual", "server", "info", "Test alert", "On the real server this also reaches the Android app, sealed with AES-GCM.");
            return {ok: true};
        }
        if (is("GET", "/api/system/honeypot")) return honeypot();
        if (is("GET", "/api/system/earthquakes")) return earthquakes();
        if (is("GET", "/api/room")) return room(Number(query.get("from")), Number(query.get("to")));
        if (is("GET", "/api/room/wave")) return shakeWave(Number(query.get("id")));
        if (is("POST", "/api/room/alerts")) {
            Object.assign(state.room.alerts, body);
            return {alerts: state.room.alerts};
        }
        if (is("POST", "/api/room/drawer")) {
            state.room.drawer = body.forget ? {closed: false, open: false, state: null, lost: false, name: null} : {...state.room.drawer, [body.learn]: true, state: body.learn, name: body.name};
            return body.forget ? {forgotten: true} : {learned: body.learn, difference: state.room.drawer.closed && state.room.drawer.open ? 41.7 : null};
        }
        if (is("POST", "/api/room/calibration")) {
            const offset = Math.round((roomAt(now / 1000)[1] + 2.4 - body.celsius) * 100) / 100;
            if (Math.abs(offset) > 15) return refuse(409, "The sensor sent nothing in the last minutes, or the difference is over 15 °C.");
            return {offset, usb: true};
        }
        if (is("GET", "/api/admin/backups")) return {count: 5, backups: backups()};
        if (is("POST", /^\/api\/admin\/backups\/.+\/verify$/)) return {backup: {sha256: "3f7a9c0d51be8e24", valid: true}};
        if (is("GET", "/api/admin/migrations")) return {count: 0, migrations: []};

        if (is("GET", "/api/drive/keys")) return {username: "demo", keys: state.keys};
        if (is("POST", "/api/drive/keys")) {
            const key = {id: newId(), name: body.name, created_at: new Date().toISOString(), last_used_at: null};
            state.keys.unshift(key);
            // The page shows its own address, which here is not a server.
            window.setTimeout(() => {
                document.querySelector("#drive-address").value = "https://your-phone:8443/dav";
            }, 80);
            return {...key, username: "demo", key: "demo2-demo3-demo4-demo5-demo6"};
        }
        if (is("DELETE", /^\/api\/drive\/keys\/(\d+)$/)) {
            state.keys = state.keys.filter((k) => k.id !== Number(found[1]));
            return {deleted: true};
        }
        return refuse(method === "GET" ? 404 : 403);
    }

    // ------------------------------------------------- the browser interfaces

    const streams = new Set();

    function raise(key, category, severity, title, message) {
        const alert = {id: newId(), alert_key: key, category, severity, title, message, event_type: "triggered", created_at: new Date().toISOString()};
        state.alerts.push(alert);
        save();
        streams.forEach((stream) => stream.emit("alert", {id: alert.id}));
    }

    const isApi = (url) => url.origin === location.origin && url.pathname.startsWith("/api/");
    const realFetch = window.fetch.bind(window);

    window.fetch = async (input, options = {}) => {
        const url = new URL(input instanceof Request ? input.url : input, location.href);
        if (!isApi(url)) {
            return realFetch(input, options);
        }
        const method = (options.method || "GET").toUpperCase();
        await new Promise((resolve) => window.setTimeout(resolve, url.pathname === "/api/ai/chat" ? 1400 : 60 + 120 * Math.random()));
        const asset = method === "GET" && assetFor(url.pathname);
        if (asset) {
            return realFetch(asset);
        }
        let body = null;
        try {
            body = typeof options.body === "string" ? JSON.parse(options.body) : null;
        } catch {
            // Not JSON: the few such requests need no content here.
        }
        try {
            const answer = handle(method, decodeURIComponent(url.pathname), url.searchParams, body);
            save();
            if (answer instanceof Blob) {
                return new Response(answer);
            }
            return new Response(JSON.stringify(answer), {status: method === "POST" ? 201 : 200, headers: {"Content-Type": "application/json"}});
        } catch (problem) {
            if (!(problem instanceof Refused)) {
                console.error("Demo:", problem);
            }
            return new Response(JSON.stringify({error: problem.message}), {status: problem.status || 500, headers: {"Content-Type": "application/json"}});
        }
    };

    /** The invented robot: it answers with its state and draws what it would see. */
    window.WebSocket = class extends EventTarget {
        static OPEN = 1;
        readyState = 1;
        speed = 0;
        turn = 0;
        angle = 0;
        way = 0;

        constructor() {
            super();
            this.timer = setInterval(() => {
                this.angle += this.turn / 5000;
                this.way += this.speed / 5;
                this.say(JSON.stringify({t: Math.round(performance.now()), s: 1, r: 0, k: 0, b: 100, mv: 4150, c: 0, d: 0, x: 0, a: 1, v: 0, vm: 15, tc: 231, h: 44, l: 180}));
            }, 200);
        }

        say(data) {
            this.dispatchEvent(new MessageEvent("message", {data}));
        }

        send(text) {
            const [name, speed, turn] = text.split(" ");
            if (name === "M") [this.speed, this.turn] = [Number(speed), Number(turn)];
            if (name === "S") this.speed = this.turn = 0;
            if (name === "cadru") setTimeout(() => this.draw(), 90);
        }

        draw() {
            const canvas = Object.assign(document.createElement("canvas"), {width: 640, height: 480});
            const pen = canvas.getContext("2d");
            pen.fillStyle = "#0a0618";
            pen.fillRect(0, 0, 640, 480);
            pen.strokeStyle = "#1d6b7a";
            for (let i = -12; i <= 12; i += 1) {
                const x = 320 + (i * 60 + (this.angle * 400) % 60);
                pen.beginPath();
                pen.moveTo(320 + (x - 320) * 0.3, 240);
                pen.lineTo(320 + (x - 320) * 3, 480);
                pen.stroke();
            }
            for (let i = 0; i < 7; i += 1) {
                const depth = (i + (((this.way / 40) % 1) + 1) % 1) / 7;
                pen.beginPath();
                pen.moveTo(0, 240 + 240 * depth ** 2);
                pen.lineTo(640, 240 + 240 * depth ** 2);
                pen.stroke();
            }
            pen.fillStyle = "#8fa8c8";
            pen.font = "20px monospace";
            pen.fillText("Invented view", 24, 40);
            canvas.toBlob(async (blob) => this.say(await blob.arrayBuffer()), "image/jpeg", 0.8);
        }
    };

    window.EventSource = class extends EventTarget {
        static CONNECTING = 0;
        static OPEN = 1;
        static CLOSED = 2;
        readyState = 0;

        constructor() {
            super();
            this.start = window.setTimeout(() => {
                this.readyState = 1;
                const at = Date.now();
                this.emit("history", Array.from({length: 90}, (_, i) => reading(at - (89 - i) * 2000)));
                this.emit("status", systemStatus());
                this.timer = window.setInterval(() => this.emit("vitals", reading(Date.now())), 2000);
            }, 250);
            streams.add(this);
        }

        emit(name, value) {
            this.dispatchEvent(new MessageEvent(name, {data: JSON.stringify(value)}));
        }

        close() {
            this.readyState = 2;
            window.clearTimeout(this.start);
            window.clearInterval(this.timer);
            streams.delete(this);
        }
    };

    // Only the vault upload uses it; the file itself is never read.
    window.XMLHttpRequest = class extends EventTarget {
        upload = new EventTarget();
        status = 0;
        responseText = "";

        open(method, address) {
            this.path = new URL(address, location.href).pathname;
        }

        send(form) {
            const file = form.get("file");
            const owner = Number(this.path.match(/vaults\/(\d+)/)?.[1] || 1);
            let step = 0;
            const timer = window.setInterval(() => {
                step += 1;
                this.upload.dispatchEvent(new ProgressEvent("progress", {lengthComputable: true, loaded: step, total: 8}));
                if (step < 8) {
                    return;
                }
                window.clearInterval(timer);
                try {
                    this.responseText = JSON.stringify(addFile(owner, form.get("path") || "", file.name, file.size));
                    this.status = 201;
                    save();
                } catch (problem) {
                    this.status = problem.status || 500;
                }
                this.dispatchEvent(new Event("load"));
            }, 90);
        }
    };

    const demoPhoto = ({path, media_type, size_bytes, modified_at}) => ({path, media_type, size_bytes, modified_at: Math.floor(modified_at), taken: null});
    const demoPhotos = (album) => state.media.filter((m) => album.paths.includes(m.path)).map(demoPhoto);
    const demoAlbum = (album) => {
        const photos = demoPhotos(album);
        return {id: album.id, name: album.name, count: photos.length, created_at: album.created_at, share: null,
            cover: photos.find((p) => p.path === album.cover) || photos.find((p) => p.media_type === "image") || photos[0] || null};
    };

    // Pictures and recordings that the pages load by address.
    function assetFor(path) {
        const media = path.match(/^\/api\/media(?:-thumbnails)?\/([^/]+)$/);
        if (media) {
            const name = decodeURIComponent(media[1]);
            return path.includes("-thumbnails") && name.endsWith(".mp4") ? "media/fractal-zoom.jpg" : `media/${name.replace(/\.jpg$/, ".svg")}`;
        }
        const recording = path.match(/^\/api\/monitor\/recordings\/(\d+)$/);
        if (recording) {
            return state.recordings.find((r) => r.id === Number(recording[1]))?.mode === "audio" ? "media/room.m4a" : "media/room.mp4";
        }
        return /^\/api\/system\/alerts\/\d+\/photo$/.test(path) ? "media/visitor.svg" : null;
    }

    for (const [type, property] of [[HTMLImageElement, "src"], [HTMLMediaElement, "src"], [HTMLVideoElement, "poster"]]) {
        const original = Object.getOwnPropertyDescriptor(type.prototype, property);
        Object.defineProperty(type.prototype, property, {
            ...original,
            set(value) {
                const url = value ? new URL(value, location.href) : null;
                original.set.call(this, (url && isApi(url) && assetFor(url.pathname)) || value);
            },
        });
    }

    function tell(text) {
        document.querySelector("#demo-note")?.remove();
        const note = document.createElement("p");
        note.id = "demo-note";
        note.setAttribute("role", "status");
        note.textContent = text;
        document.body.append(note);
        window.setTimeout(() => note.remove(), 4500);
    }

    document.addEventListener("click", (event) => {
        const link = event.target instanceof Element && event.target.closest("a[href]");
        const url = link && new URL(link.href, location.href);
        if (url && link.closest("#search-dialog") && /^\/[a-z]*$/.test(url.pathname)) {
            // A page of the server, found by its name.
            event.preventDefault();
            location.href = `${url.pathname.slice(1) || "index"}.html`;
            return;
        }
        if (!url || !isApi(url)) {
            return;
        }
        event.preventDefault();
        const asset = assetFor(url.pathname);
        if (asset && !url.searchParams.has("download")) {
            window.open(asset, "_blank", "noopener");
        } else {
            tell("Downloads are switched off in the demo.");
        }
    }, true);

    window.addEventListener("DOMContentLoaded", () => {
        const bar = document.createElement("div");
        bar.id = "demo-bar";
        const text = document.createElement("span");
        const strong = document.createElement("strong");
        strong.textContent = "Demo";
        text.append(strong, " Invented data. Nothing you do here leaves your browser.");
        const link = (label, address) => {
            const element = document.createElement("a");
            element.href = address;
            element.textContent = label;
            return element;
        };
        const reset = document.createElement("button");
        reset.type = "button";
        reset.textContent = "Start over";
        reset.addEventListener("click", () => {
            sessionStorage.removeItem(KEY);
            location.reload();
        });
        const actions = document.createElement("nav");
        actions.append(link("About the project", "../"), link("Source code", "https://github.com/clementinny/cloud-in-buzunar"), reset);
        bar.append(text, actions);
        document.body.prepend(bar);
        // One alert while somebody is looking, to show that pages are told at once.
        if (!sessionStorage.getItem(`${KEY}-moved`)) {
            window.setTimeout(() => {
                if (streams.size) {
                    sessionStorage.setItem(`${KEY}-moved`, "1");
                    raise("device:1:movement", "device", "warning", "The monitor phone was moved", "The demo phone felt that it was moved and took a picture.");
                    tell("The phone was moved: a new alert is under the bell.");
                }
            }, 20_000);
        }
    });
})();
