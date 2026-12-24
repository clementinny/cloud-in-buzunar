// One day on a bar: recordings, voices, the phone being touched, alerts and photos.
// Any moment can be played; the recordings follow one another by themselves.
(() => {
    "use strict";

    const REFRESH_MS = 30_000;
    const NEAR_PX = 12;
    const TALK_GAP = 90;
    const LINES = 5;
    const LANES = ["recording", "voice", "touch", "alert", "photo"];
    const COLORS = {voice: "var(--voice)", touch: "var(--touch)", alert: "var(--alert)", photo: "var(--photo)"};

    const find = (id) => document.querySelector(`#day-${id}`);
    const track = find("track");
    const scroll = find("scroll");
    const video = find("video");
    const message = find("message");
    const date = find("date");

    let start = 0;
    let end = 0;
    let first = 0;
    let recordings = [];
    let moments = [];
    let kind = "all";
    let zoom = 1;
    let playing = null;
    let turn = 0;
    let soundUrl = "";
    let drawn = "";
    let playLine = null;
    let hoverLine = null;

    const make = (tag, className = "", text = "") => {
        const element = document.createElement(tag);
        element.className = className;
        element.textContent = text;
        return element;
    };
    const pad = (value) => String(value).padStart(2, "0");
    const dayOf = (when) => `${when.getFullYear()}-${pad(when.getMonth() + 1)}-${pad(when.getDate())}`;
    const clock = (seconds, full = false) => new Date(seconds * 1000).toLocaleTimeString("en-GB", {hour: "2-digit", minute: "2-digit", ...(full ? {second: "2-digit"} : {})});
    const count = (number, one, many) => number && `${number} ${number === 1 ? one : many}`;

    function say(text = "") {
        message.textContent = text;
        message.hidden = !text;
    }

    // ---- What happened ----

    /** Voices close to each other are one conversation. */
    function talks() {
        const found = [];
        for (const recording of recordings) {
            for (const voice of recording.voices) {
                const at = recording.start + voice.start;
                const until = recording.start + voice.end;
                const last = found.at(-1);
                const line = {at, text: voice.text};
                if (last && at - last.end < TALK_GAP) {
                    last.end = Math.max(last.end, until);
                    last.lines.push(line);
                } else {
                    found.push({kind: "voice", at, end: until, lines: [line], title: "Voices"});
                }
            }
        }
        return found;
    }

    function collect(day) {
        const alerts = day.alerts.map((alert) => ({
            kind: alert.touched || alert.category === "charger" ? "touch" : "alert", at: alert.at, title: alert.title,
            text: alert.type === "resolved" ? alert.message || "Resolved." : alert.message, solved: alert.type === "resolved",
            picture: alert.photo ? {small: `/api/system/alerts/${alert.id}/photo`} : null,
        }));
        const photos = day.photos.map((photo) => {
            const path = encodeURIComponent(photo.path);
            const small = `/api/media-thumbnails/${path}?v=${photo.modified_at}`;
            return {kind: "photo", at: photo.at, title: photo.path, text: photo.film ? "Film" : "Photo",
                picture: {small, large: `${small}&size=large`, file: `/api/media/${path}`, film: photo.film}};
        });
        return [...talks(), ...alerts, ...photos].sort((a, b) => a.at - b.at);
    }

    // ---- The bar ----

    const part = (seconds) => (seconds - start) / (end - start) * 100;

    function mark(className, row, from, to = null, color = "") {
        const element = make("span", `day-mark ${className}`);
        element.style.setProperty("--row", row);
        element.style.left = `${Math.max(0, part(from))}%`;
        if (to !== null) {
            element.style.width = `${Math.min(100, part(to)) - Math.max(0, part(from))}%`;
        }
        if (color) {
            element.style.setProperty("--dot", color);
        }
        return element;
    }

    function line(className) {
        const element = make("span", `day-line ${className}`);
        element.append(make("span"));
        element.hidden = true;
        return element;
    }

    function place(element, seconds, full) {
        element.hidden = seconds < start || seconds > end;
        element.style.left = `${part(seconds)}%`;
        element.classList.toggle("is-flipped", part(seconds) * track.clientWidth / 100 > track.clientWidth - 70);
        element.firstChild.textContent = clock(seconds, full);
    }

    function hours() {
        const step = zoom >= 24 ? 600 : zoom >= 4 ? 1800 : scroll.clientWidth < 500 ? 6 * 3600 : 3 * 3600;
        const marks = [];
        // By the clock on the wall, also on the two days a year with 23 or 25 hours.
        for (let at = start; at < end; at += step) {
            const hour = make("span", "day-hour", clock(at));
            hour.style.left = `${part(at)}%`;
            marks.push(hour);
        }
        return marks;
    }

    function drawBar() {
        const parts = hours();
        const now = Date.now() / 1000;
        if (now < end) {
            const rest = make("span", "day-rest");
            rest.style.left = `${Math.max(0, part(now))}%`;
            rest.style.right = "0";
            parts.push(rest);
        }
        for (const recording of recordings) {
            const element = mark("is-recording", 0, recording.start, recording.end);
            element.classList.toggle("is-playing", recording.id === playing?.id);
            recording.mark = element;
            parts.push(element, ...recording.voices.map((voice) => mark("is-voice", 1, recording.start + voice.start, recording.start + voice.end)));
        }
        for (const moment of moments) {
            if (moment.kind !== "voice") {
                parts.push(mark("is-dot", LANES.indexOf(moment.kind), moment.at, null, COLORS[moment.kind]));
            }
        }
        playLine = line("is-play");
        hoverLine = line("is-hover");
        track.replaceChildren(...parts, playLine, hoverLine);
        follow();
    }

    function setZoom(value, center = null) {
        const middle = center ?? (scroll.scrollLeft + scroll.clientWidth / 2) / track.clientWidth;
        zoom = value;
        track.style.width = `${zoom * 100}%`;
        for (const button of document.querySelectorAll("[data-zoom]")) {
            button.setAttribute("aria-pressed", String(Number(button.dataset.zoom) === zoom));
        }
        drawBar();
        scroll.scrollLeft = middle * track.clientWidth - scroll.clientWidth / 2;
    }

    function pointed(event) {
        const box = track.getBoundingClientRect();
        const at = start + (event.clientX - box.left) / box.width * (end - start);
        const top = event.clientY - box.top - 26;
        const lane = LANES[Math.floor(top / ((box.height - 26) / LANES.length))] || "recording";
        return {at, lane, near: NEAR_PX / box.width * (end - start)};
    }

    track.addEventListener("click", (event) => {
        const {at, lane, near} = pointed(event);
        const distance = (moment) => Math.max(moment.at - at, at - (moment.end ?? moment.at), 0);
        const close = moments.filter((moment) => moment.kind === lane && distance(moment) <= near).sort((a, b) => distance(a) - distance(b))[0];
        if (close) {
            openMoment(close, close.kind === "voice" ? Math.max(close.at, Math.min(at, close.end)) : close.at);
        } else {
            play(at, near);
        }
    });
    track.addEventListener("pointermove", (event) => event.pointerType === "mouse" && place(hoverLine, pointed(event).at, zoom >= 24));
    track.addEventListener("pointerleave", () => { hoverLine.hidden = true; });

    // ---- Playing ----

    function follow() {
        if (!playing || !playLine) {
            return;
        }
        const at = playing.start + video.currentTime;
        place(playLine, at, true);
        find("now").textContent = `${clock(at, true)} · ${playing.mode === "audio" ? "sound only" : "camera"}`;
    }

    /** Moves an enlarged bar to a moment that is out of sight. */
    function reveal(at) {
        const left = part(at) * track.clientWidth / 100 - scroll.scrollLeft;
        if (left < 20 || left > scroll.clientWidth - 40) {
            scroll.scrollLeft += left - scroll.clientWidth / 2;
        }
    }

    /** Plays from a moment of the day. Between recordings, the nearest one within `near` seconds. */
    async function play(at, near = 0) {
        const gap = (recording) => Math.max(recording.start - at, at - recording.end, 0);
        const recording = recordings.filter((entry) => gap(entry) <= Math.max(near, 2)).sort((a, b) => gap(a) - gap(b))[0];
        if (!recording) {
            say(`Nothing was recorded at ${clock(at, true)}, or the recording is no longer kept.`);
            return false;
        }
        say();
        await load(recording, Math.min(Math.max(0, at - recording.start), Math.max(0, recording.end - recording.start - 1)));
        return true;
    }

    async function load(recording, offset) {
        const mine = ++turn;
        find("player").hidden = false;
        if (playing?.id !== recording.id) {
            playing?.mark?.classList.remove("is-playing");
            playing = recording;
            recording.mark?.classList.add("is-playing");
            video.classList.toggle("is-sound", recording.mode === "audio");
            let source = recording.play_url;
            if (recording.mode === "audio") {
                // The phone's sound files play in browsers only after the server converts them.
                video.pause();
                find("now").textContent = "Preparing the sound…";
                const response = await fetch(`${source}?browser=1`, {cache: "no-store"}).catch(() => null);
                const blob = response?.ok ? await response.blob().catch(() => null) : null;
                if (mine !== turn) {
                    return;
                }
                if (!blob) {
                    playing = null;
                    say("The recording could not be loaded.");
                    return;
                }
                URL.revokeObjectURL(soundUrl);
                soundUrl = URL.createObjectURL(blob);
                source = soundUrl;
            }
            video.src = source;
        }
        video.currentTime = offset;
        follow();
        reveal(recording.start + offset);
        video.play().catch(() => {
            // Some browsers want one more click; the player waits at the right moment.
        });
        if (video.getBoundingClientRect().top < 0 || video.getBoundingClientRect().bottom > window.innerHeight) {
            find("player").scrollIntoView({behavior: "smooth", block: "nearest"});
        }
    }

    video.addEventListener("timeupdate", follow);
    video.addEventListener("error", () => playing && say("This recording could not be played."));
    video.addEventListener("ended", () => {
        const next = recordings.find((recording) => recording.start >= playing.end - 1 && recording.id !== playing.id);
        // A longer pause is a real one: the monitor was off.
        if (next && next.start - playing.end < 120) {
            load(next, 0);
        }
    });

    // ---- The list ----

    function showPicture(moment) {
        const {small, large = small, file = small, film = false} = moment.picture;
        window.PhotoViewer.open([{video: film, title: moment.title, detail: clock(moment.at, true), small, large, file, download: null, name: ""}], 0);
    }

    async function openMoment(moment, at = moment.at) {
        // A little earlier, to see what led to it.
        const before = moment.kind === "voice" ? 1 : 4;
        if (moment.kind === "photo") {
            showPicture(moment);
        } else if (await play(at - before, before + 2)) {
            return;
        } else if (moment.picture) {
            say();
            showPicture(moment);
        }
    }

    function said(moment) {
        const box = make("ul", "day-said");
        const spoken = moment.lines.filter((entry) => entry.text);
        const add = (entries) => box.append(...entries.map((entry) => {
            const item = make("li");
            const button = make("button", "", entry.text);
            button.type = "button";
            button.title = `Play from ${clock(entry.at, true)}`;
            button.addEventListener("click", () => openMoment(moment, entry.at));
            item.append(button);
            return item;
        }));
        add(spoken.slice(0, LINES));
        if (spoken.length > LINES) {
            const more = make("li");
            const button = make("button", "", `${spoken.length - LINES} more…`);
            button.type = "button";
            button.addEventListener("click", () => {
                more.remove();
                add(spoken.slice(LINES));
            });
            more.append(button);
            box.append(more);
        }
        return box;
    }

    function row(moment) {
        const item = make("li", "day-event");
        const time = make("button", "day-time", clock(moment.at));
        const dot = make("i");
        const body = make("div");
        time.type = "button";
        time.title = moment.kind === "photo" ? "Open" : "Play from here";
        time.addEventListener("click", () => openMoment(moment));
        dot.style.setProperty("--dot", COLORS[moment.kind]);
        body.append(make("strong", "", moment.solved ? `Resolved: ${moment.title}` : moment.title));
        if (moment.kind === "voice") {
            const seconds = Math.max(1, Math.round(moment.end - moment.at));
            const long = seconds < 90 ? `${seconds} s` : `${Math.round(seconds / 60)} min`;
            body.append(make("p", "", moment.lines.some((entry) => entry.text) ? `until ${clock(moment.end)}` : `${long}, not written down`), said(moment));
        } else if (moment.text) {
            body.append(make("p", "", moment.text));
        }
        item.append(time, dot, body);
        if (moment.picture) {
            const button = make("button", "day-picture");
            const image = make("img");
            button.type = "button";
            button.setAttribute("aria-label", `Open the picture from ${clock(moment.at)}`);
            image.alt = "";
            image.loading = "lazy";
            image.addEventListener("error", () => button.remove());
            image.src = moment.picture.small;
            button.append(image);
            button.addEventListener("click", () => showPicture(moment));
            item.append(button);
        }
        return item;
    }

    function drawList() {
        const shown = moments.filter((moment) => kind === "all" || moment.kind === kind).reverse();
        const empty = make("li", "", recordings.length || moments.length ? "Nothing of this kind on this day." : "Nothing is kept from this day.");
        find("events").replaceChildren(...(shown.length ? shown.map(row) : [empty]));
        for (const button of document.querySelectorAll("[data-kind]")) {
            button.setAttribute("aria-pressed", String(button.dataset.kind === kind));
        }
    }

    // ---- Which day ----

    async function load24({quiet = false} = {}) {
        const [from, to] = [start, end];
        const response = await fetch(`/api/day?from=${from}&to=${to}`, {cache: "no-store"});
        const day = await response.json().catch(() => ({}));
        if (from !== start) {
            return;
        }
        if (!response.ok) {
            throw new Error(response.status === 401 ? "Sign in from the dashboard." : day.error || `The server answered ${response.status}.`);
        }
        const content = JSON.stringify([day.recordings, day.alerts, day.photos]);
        first = day.first || start;
        date.min = dayOf(new Date(first * 1000));
        find("previous").disabled = start <= first;
        if (quiet && content === drawn) {
            return;
        }
        drawn = content;
        recordings = day.recordings;
        moments = collect(day);
        playing = playing && (recordings.find((entry) => entry.id === playing.id) || playing);
        const hoursRecorded = recordings.reduce((sum, entry) => sum + Math.min(entry.end, end) - Math.max(entry.start, start), 0) / 3600;
        const total = (wanted) => moments.filter((moment) => moment.kind === wanted).length;
        find("facts").textContent = [
            hoursRecorded ? `${hoursRecorded < 1 ? `${Math.max(1, Math.round(hoursRecorded * 60))} min` : `${hoursRecorded.toFixed(1)} h`} recorded` : "Nothing recorded",
            count(total("voice"), "conversation", "conversations"), count(total("touch"), "phone event", "phone events"),
            count(total("alert"), "alert", "alerts"), count(total("photo"), "photo", "photos"),
        ].filter(Boolean).join(" · ");
        drawBar();
        drawList();
    }

    /** "#2026-12-24", or "#2026-12-24T14:05" to play from that minute. */
    async function route() {
        const wanted = location.hash.match(/^#(\d{4})-(\d\d)-(\d\d)(?:T(\d\d):(\d\d))?$/);
        const today = new Date();
        const midnight = wanted ? new Date(Number(wanted[1]), Number(wanted[2]) - 1, Number(wanted[3])) : new Date(today.getFullYear(), today.getMonth(), today.getDate());
        const next = new Date(midnight.getFullYear(), midnight.getMonth(), midnight.getDate() + 1);
        turn += 1;
        video.pause();
        playing = null;
        find("player").hidden = true;
        [start, end] = [midnight.getTime() / 1000, next.getTime() / 1000];
        [recordings, moments, drawn] = [[], [], ""];
        date.value = dayOf(midnight);
        date.max = dayOf(today);
        find("next").disabled = end * 1000 > Date.now();
        const isToday = dayOf(midnight) === dayOf(today);
        find("today").disabled = isToday;
        find("title").textContent = isToday ? "Today" : midnight.toLocaleDateString("en-GB", {weekday: "long", day: "numeric", month: "long"});
        find("facts").textContent = "Loading…";
        say();
        try {
            await load24();
            if (wanted?.[4]) {
                const at = new Date(midnight.getFullYear(), midnight.getMonth(), midnight.getDate(), Number(wanted[4]), Number(wanted[5])).getTime() / 1000;
                await play(at, 60);
            }
        } catch (error) {
            find("facts").textContent = "";
            say(error.message);
        }
    }

    function goTo(day) {
        location.hash = dayOf(day);
    }

    const shift = (days) => {
        const middle = new Date(start * 1000);
        goTo(new Date(middle.getFullYear(), middle.getMonth(), middle.getDate() + days));
    };
    find("previous").addEventListener("click", () => shift(-1));
    find("next").addEventListener("click", () => shift(1));
    find("today").addEventListener("click", () => goTo(new Date()));
    date.addEventListener("change", () => date.value && (location.hash = date.value));
    for (const button of document.querySelectorAll("[data-zoom]")) {
        button.addEventListener("click", () => setZoom(Number(button.dataset.zoom), playing ? part(playing.start + video.currentTime) / 100 : undefined));
    }
    for (const button of document.querySelectorAll("[data-kind]")) {
        button.addEventListener("click", () => {
            kind = button.dataset.kind;
            drawList();
        });
    }
    window.addEventListener("resize", () => recordings && drawBar());
    window.addEventListener("hashchange", route);
    window.setInterval(() => {
        if (!document.hidden && end * 1000 > Date.now()) {
            load24({quiet: true}).catch(() => {});
        }
    }, REFRESH_MS);
    route();
})();
