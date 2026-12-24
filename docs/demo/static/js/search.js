// One search over the whole server, from any page: the magnifier, Ctrl+K or "/".
(() => {
    "use strict";

    const WAIT_MS = 220;
    const PAGES = [
        ["Dashboard", "/", "home start files vault upload"], ["Photos", "/photos", "pictures albums timeline gallery poze"],
        ["Media", "/media", "music movies films upload muzica filme"], ["Downloads", "/downloads", "torrent magnet aria2 transmission descarcari"],
        ["Messages", "/messages", "chat conversations mesaje"], ["Local AI", "/ai", "assistant qwen chat"], ["Ask about the server", "/ai#server", "question what happened intreaba", true],
        ["Live monitor", "/monitor", "camera microphone recordings voices inregistrari", true], ["Day timeline", "/day", "today yesterday events what happened zi cronologie", true], ["Service status", "/status", "cpu battery temperature alerts backups earthquakes stare baterie", true],
        ["Automatic watchers", "/watchers", "web pages verificari", true], ["Phone screen", "/mirror", "mirror remote control ecran telefon", true],
    ];
    const KINDS = {
        pages: ["Pages", "→"], photos: ["Photos", "▣"], albums: ["Albums", "❏"], files: ["Files", "▤"], music: ["Music", "♫"],
        messages: ["Messages", "✉\uFE0E"], voices: ["Said on recordings", "⟁"], ai: ["Local AI", "◇"],
    };

    const make = (tag, className = "", text = "") => {
        const element = document.createElement(tag);
        element.className = className;
        element.textContent = text;
        return element;
    };
    /** Without capitals and marks, like the server. */
    const fold = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
    const wordsOf = (text) => [...new Set(fold(text).split(/\s+/).filter(Boolean))].slice(0, 8);

    const open = make("button");
    open.id = "search-open";
    open.type = "button";
    open.title = "Search (Ctrl+K)";
    open.setAttribute("aria-label", "Search");
    open.setAttribute("aria-haspopup", "dialog");
    open.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5 21 21"/></svg>';

    const dialog = make("dialog");
    dialog.id = "search-dialog";
    dialog.setAttribute("aria-label", "Search");
    const head = make("div", "search-head");
    const input = make("input");
    input.type = "search";
    input.maxLength = 100;
    input.placeholder = "Files, photos, messages, a date, something that was said…";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.setAttribute("aria-label", "Search the server");
    const close = make("button", "", "✕");
    close.type = "button";
    close.setAttribute("aria-label", "Close");
    const state = make("p", "search-state");
    state.setAttribute("role", "status");
    const results = make("div", "search-results");
    head.append(input, close);
    dialog.append(head, state, results);

    let admin = false;
    let timer = 0;
    let request = null;

    /** The text with the found words marked. Folding can change the length, so letters are counted. */
    function marked(text, words) {
        const letters = [...text];
        let folded = "";
        const origin = [];
        letters.forEach((letter, index) => {
            const plain = fold(letter);
            folded += plain;
            for (let i = 0; i < plain.length; i += 1) {
                origin.push(index);
            }
        });
        const hit = new Set();
        for (const word of words) {
            for (let at = folded.indexOf(word); at >= 0; at = folded.indexOf(word, at + word.length)) {
                for (let i = at; i < at + word.length; i += 1) {
                    hit.add(origin[i]);
                }
            }
        }
        const parts = [];
        let run = "";
        letters.forEach((letter, index) => {
            run += letter;
            const on = hit.has(index);
            if (index === letters.length - 1 || hit.has(index + 1) !== on) {
                parts.push(on ? make("mark", "", run) : run);
                run = "";
            }
        });
        return parts;
    }

    function size(bytes) {
        const units = ["B", "KB", "MB", "GB"];
        let value = bytes;
        let unit = 0;
        while (value >= 1000 && unit < units.length - 1) {
            value /= 1024;
            unit += 1;
        }
        return `${unit && value < 100 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
    }

    const dayText = (value) => new Date(value).toLocaleDateString("en-GB", {day: "numeric", month: "short", year: "numeric"});
    const timeText = (value) => `${dayText(value)}, ${new Date(value).toLocaleTimeString("en-GB", {hour: "2-digit", minute: "2-digit"})}`;

    function describe(kind, item) {
        if (kind === "files") {
            return [item.detail || "My files", item.folder ? "folder" : size(item.size_bytes)].join(" · ");
        }
        if (kind === "photos") {
            return [item.day && dayText(`${item.day}T12:00:00`), item.film && "film", size(item.size_bytes)].filter(Boolean).join(" · ");
        }
        if (kind === "music") {
            return size(item.size_bytes);
        }
        return item.when ? timeText(item.when) : item.detail || "";
    }

    function row(kind, item, words) {
        const link = make("a", "search-item");
        link.href = item.link;
        if (kind === "music") {
            link.target = "_blank";
            link.rel = "noopener";
        }
        const icon = make("span", "search-icon", item.folder ? "▸" : KINDS[kind][1]);
        icon.setAttribute("aria-hidden", "true");
        if (item.picture) {
            const image = make("img");
            image.alt = "";
            image.loading = "lazy";
            image.addEventListener("error", () => image.remove());
            image.src = item.picture;
            icon.append(image);
        }
        const body = make("span", "search-text");
        const title = make("strong");
        const named = ["photos", "files", "albums", "music", "pages"].includes(kind);
        title.append(...(named ? marked(item.title, words) : [item.mine && kind === "messages" ? `You → ${item.title}` : item.title]));
        body.append(title);
        if (item.text) {
            const text = make("span", "search-quote");
            text.append(...marked(item.text, words));
            body.append(text);
        }
        const detail = describe(kind, item);
        if (detail) {
            body.append(make("small", "", detail));
        }
        link.append(icon, body);
        return link;
    }

    function section(kind, items, total, words) {
        const box = make("section");
        const [name] = KINDS[kind] || [kind];
        box.append(make("h3", "", total > items.length ? `${name} · first ${items.length} of ${total}` : name), ...items.map((item) => row(kind, item, words)));
        return box;
    }

    function pages(words) {
        const found = PAGES.filter(([name, link, about, onlyAdmin]) => (admin || !onlyAdmin) && words.every((word) => fold(`${name} ${about}`).split(/\s+/).some((part) => part.startsWith(word))));
        return found.slice(0, 4).map(([title, link]) => ({title, link}));
    }

    async function search() {
        const query = input.value.trim();
        const words = wordsOf(query);
        request?.abort();
        if (words.join("").length < 2) {
            results.replaceChildren();
            state.textContent = "Write at least two letters. A date works too: 24 december.";
            return;
        }
        request = new AbortController();
        const mine = request;
        state.textContent = "Searching…";
        const near = pages(words);
        try {
            const response = await fetch("/api/search", {
                method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify({query}), signal: mine.signal,
            });
            const answer = await response.json().catch(() => ({}));
            if (!response.ok) {
                throw new Error(answer.error || `The server answered ${response.status}.`);
            }
            const groups = answer.groups.filter((entry) => KINDS[entry.kind]);
            const count = groups.reduce((sum, entry) => sum + entry.total, 0);
            results.replaceChildren(
                ...(near.length ? [section("pages", near, near.length, words)] : []),
                ...groups.map((entry) => section(entry.kind, entry.items, entry.total, words)),
            );
            results.scrollTop = 0;
            state.textContent = count ? `${count} ${count === 1 ? "result" : "results"}` : near.length ? "" : "Nothing found. Try fewer words.";
        } catch (error) {
            if (request === mine && error.name !== "AbortError") {
                results.replaceChildren();
                state.textContent = error.message;
            }
        }
    }

    function show() {
        if (dialog.open || document.querySelector("dialog[open], .pv")) {
            return;
        }
        dialog.showModal();
        input.select();
        search();
    }

    const links = () => [...results.querySelectorAll("a")];

    dialog.addEventListener("keydown", (event) => {
        const all = links();
        const at = all.indexOf(document.activeElement);
        if (event.key === "ArrowDown") {
            all[Math.min(at + 1, all.length - 1)]?.focus();
        } else if (event.key === "ArrowUp") {
            (at > 0 ? all[at - 1] : input).focus();
        } else if (event.key === "Enter" && document.activeElement === input) {
            all[0]?.click();
        } else {
            return;
        }
        event.preventDefault();
    });
    input.addEventListener("input", () => {
        window.clearTimeout(timer);
        timer = window.setTimeout(search, WAIT_MS);
    });
    results.addEventListener("click", (event) => {
        const link = event.target.closest("a");
        if (link && !event.ctrlKey && !event.metaKey && !event.shiftKey && link.target !== "_blank") {
            dialog.close();
            // The same place again: the page would not notice.
            if (link.href === location.href) {
                window.dispatchEvent(new HashChangeEvent("hashchange"));
            }
        }
    });
    dialog.addEventListener("click", (event) => event.target === dialog && dialog.close());
    dialog.addEventListener("close", () => request?.abort());
    close.addEventListener("click", () => dialog.close());
    open.addEventListener("click", show);
    document.addEventListener("keydown", (event) => {
        const typing = event.target instanceof Element && event.target.closest("input, textarea, select, canvas, [contenteditable]");
        if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === "k" || (event.key === "/" && !typing && !event.ctrlKey)) {
            event.preventDefault();
            show();
        }
    });

    async function start() {
        const response = await fetch("/api/auth/me");
        if (response.ok) {
            admin = (await response.json()).user.role === "admin";
            document.body.append(open, dialog);
        }
    }

    start().catch(() => {});
})();
