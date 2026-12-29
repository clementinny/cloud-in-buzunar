// Notification centre: a bell on every page, for administrators only.
(() => {
    "use strict";

    const SEEN_KEY = "cloud-notifications-seen";
    const REFRESH_MS = 30_000;
    const PHONE = ["charger", "device", "battery", "voice"];
    const FILTERS = [["all", "All"], ["phone", "Phone"], ["server", "Server"]];
    const ICONS = {charger: "⚡\uFE0E", device: "◈", voice: "⟁", battery: "▮", thermal: "△", honeypot: "⬡", earthquake: "≋", network: "⌁", room: "⌂", storage: "▤"};

    let events = [];
    let filter = "all";
    let seen = 0;

    try {
        seen = Number(localStorage.getItem(SEEN_KEY)) || 0;
    } catch {
        // Private browsing: everything simply counts as new.
    }

    function make(tag, className, text) {
        const element = document.createElement(tag);
        if (className) {
            element.className = className;
        }
        if (text !== undefined) {
            element.textContent = text;
        }
        return element;
    }

    const bell = make("button");
    bell.id = "notify-bell";
    bell.type = "button";
    bell.setAttribute("aria-haspopup", "dialog");
    bell.setAttribute("aria-expanded", "false");
    bell.setAttribute("aria-controls", "notify-panel");
    bell.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3a6 6 0 0 0-6 6v4l-2 4h16l-2-4V9a6 6 0 0 0-6-6zM10 20a2 2 0 0 0 4 0"/></svg>';
    const badge = make("span", "notify-badge");
    badge.hidden = true;
    bell.append(badge);

    const panel = make("section");
    panel.id = "notify-panel";
    panel.setAttribute("role", "dialog");
    panel.setAttribute("aria-label", "Notifications");
    panel.hidden = true;
    const tabs = make("div", "notify-tabs");
    const list = make("ol", "notify-list");
    panel.append(make("h2", "", "Notifications"), tabs, list);

    for (const [value, label] of FILTERS) {
        const tab = make("button", "", label);
        tab.type = "button";
        tab.dataset.filter = value;
        tab.addEventListener("click", () => {
            filter = value;
            render();
        });
        tabs.append(tab);
    }

    function when(value) {
        const date = new Date(value);
        const minutes = Math.floor((Date.now() - date) / 60_000);
        const time = date.toLocaleTimeString("en-GB", {hour: "2-digit", minute: "2-digit"});
        if (minutes < 1) {
            return "just now";
        }
        if (minutes < 60) {
            return `${minutes} min ago`;
        }
        if (date.toDateString() === new Date().toDateString()) {
            return `today, ${time}`;
        }
        return `${date.toLocaleDateString("en-GB", {day: "numeric", month: "short"})}, ${time}`;
    }

    // Newest first; the same alert several times in a row becomes one line with a counter.
    function grouped() {
        const groups = [];
        for (const event of [...events].reverse()) {
            const phone = PHONE.includes(event.category);
            if (filter !== "all" && phone !== (filter === "phone")) {
                continue;
            }
            const last = groups.at(-1);
            if (last?.event.alert_key === event.alert_key) {
                last.count += 1;
            } else {
                groups.push({event, count: 1});
            }
        }
        return groups;
    }

    // The picture taken when the phone was touched. Kept between redraws, removed if there is none.
    const photos = new Map();

    function photo(event) {
        if (!photos.has(event.id)) {
            const link = make("a", "notify-photo");
            link.href = `/api/system/alerts/${event.id}/photo`;
            link.target = "_blank";
            link.rel = "noopener";
            const image = make("img");
            image.loading = "lazy";
            image.alt = `Picture taken by the phone, ${when(event.created_at)}`;
            image.src = link.href;
            image.addEventListener("error", () => {
                link.hidden = true;
                // The alert is announced before its picture is saved.
                if (Date.now() - new Date(event.created_at) < 60_000) {
                    window.setTimeout(() => photos.delete(event.id), 5_000);
                }
            });
            link.append(image);
            photos.set(event.id, link);
        }
        return photos.get(event.id);
    }

    function render() {
        const unread = events.filter((event) => event.id > seen).length;
        badge.hidden = unread === 0;
        badge.textContent = unread > 99 ? "99+" : String(unread);
        bell.classList.toggle("has-unread", unread > 0);
        bell.setAttribute("aria-label", unread ? `Notifications, ${unread} new` : "Notifications");

        for (const tab of tabs.children) {
            tab.setAttribute("aria-pressed", String(tab.dataset.filter === filter));
        }
        const rows = grouped().map(({event, count}) => {
            const row = make("li", `notify-item is-${event.severity}`);
            row.classList.toggle("is-new", event.id > seen);
            const title = make("strong", "", event.title);
            if (count > 1) {
                title.append(make("span", "notify-count", `×${count}`));
            }
            const time = make("time", "", when(event.created_at));
            time.dateTime = event.created_at;
            time.title = new Date(event.created_at).toLocaleString("en-GB");
            const body = make("div");
            body.append(title, make("p", "", event.message), time);
            if (/^device:\d+:(screen|movement)$/.test(event.alert_key)) {
                body.append(photo(event));
            }
            const icon = make("span", "notify-icon", ICONS[event.category] ?? "●");
            icon.setAttribute("aria-hidden", "true");
            row.append(icon, body);
            return row;
        });
        list.replaceChildren(...(rows.length ? rows : [make("li", "notify-empty", "Nothing here yet.")]));
    }

    function toggle(open) {
        panel.hidden = !open;
        bell.setAttribute("aria-expanded", String(open));
        if (open) {
            render(); // the new ones stay highlighted while the panel is open
        }
        seen = Math.max(seen, events.at(-1)?.id ?? 0);
        try {
            localStorage.setItem(SEEN_KEY, String(seen));
        } catch {
            // The counter then lasts only until the page is closed.
        }
        if (open) {
            badge.hidden = true;
            bell.classList.remove("has-unread");
        } else {
            render();
        }
    }

    async function refresh() {
        const response = await fetch("/api/system/alerts?limit=100");
        if (!response.ok) {
            return response.status !== 401 && response.status !== 403;
        }
        const loaded = (await response.json()).alerts ?? [];
        if (loaded.at(-1)?.id !== events.at(-1)?.id || !bell.isConnected) {
            events = loaded;
            render();
        }
        return true;
    }

    async function start() {
        if (!await refresh().catch(() => true)) {
            return; // not an administrator
        }
        document.body.append(bell, panel);
        bell.addEventListener("click", () => toggle(panel.hidden));
        document.addEventListener("keydown", (event) => {
            if (event.key === "Escape" && !panel.hidden) {
                toggle(false);
                bell.focus();
            }
        });
        document.addEventListener("pointerdown", (event) => {
            if (!panel.hidden && !panel.contains(event.target) && !bell.contains(event.target)) {
                toggle(false);
            }
        });
        const update = () => {
            if (document.visibilityState === "visible") {
                refresh().catch(() => {});
            }
        };
        window.setInterval(update, REFRESH_MS);
        document.addEventListener("visibilitychange", update);
        window.addEventListener("cloud-live-alert", update);
    }

    start();
})();
