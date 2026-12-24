// The Photos page: the library by day, and albums made of it. Full screen is photo-viewer.js.
(() => {
    "use strict";

    const HOLD_MS = 450;
    const MOST_SENT = 30;
    const find = (id) => document.querySelector(`#${id}`);
    const title = find("photos-title");
    const facts = find("photos-facts");
    const message = find("photos-message");
    const bar = find("photos-bar");
    const month = find("photos-month");
    const views = {timeline: find("timeline-view"), albums: find("albums-view"), album: find("album-view")};

    let photos = [];
    let album = null;
    let selecting = false;
    const selected = new Map();

    // ---- Server ----

    async function ask(path, method = "GET", body = undefined) {
        const response = await fetch(path, {
            method, cache: "no-store",
            headers: body === undefined ? {} : {"Content-Type": "application/json"},
            body: body === undefined ? undefined : JSON.stringify(body),
        });
        const answer = await response.json().catch(() => ({}));
        if (!response.ok) {
            throw new Error(response.status === 401 ? "Sign in from the dashboard." : answer.error || `The server answered ${response.status}.`);
        }
        return answer;
    }

    function say(text = "") {
        message.textContent = text;
        message.hidden = !text;
    }

    /** Runs an action of a button and shows what went wrong, if anything. */
    const guarded = (work) => async (...values) => {
        say();
        try {
            await work(...values);
        } catch (error) {
            say(error.message);
        }
    };

    // ---- Dates ----

    const pad = (value) => String(value).padStart(2, "0");

    /** The camera's date; otherwise the file's, in the time zone of this device. */
    function whenOf(photo) {
        if (photo.taken) {
            return photo.taken;
        }
        const date = new Date(photo.modified_at * 1000);
        return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
    }

    const written = (when, options) => new Date(`${when.slice(0, 10)}T12:00:00`).toLocaleDateString("en-GB", options);
    const dayName = (when) => written(when, {weekday: "long", day: "numeric", month: "long", year: "numeric"});
    const monthName = (when) => written(when, {month: "long", year: "numeric"});
    const prepare = (list) => list.map((photo) => ({...photo, when: whenOf(photo)}));

    function amount(list) {
        const films = list.filter((photo) => photo.media_type === "video").length;
        const stills = list.length - films;
        return [stills && `${stills} ${stills === 1 ? "photo" : "photos"}`, films && `${films} ${films === 1 ? "film" : "films"}`].filter(Boolean).join(" · ") || "Nothing here yet";
    }

    // ---- Tiles ----

    const address = (photo, kind, extra = "") => `/api/${kind}/${encodeURIComponent(photo.path)}?v=${photo.modified_at}${extra}`;
    const item = (photo) => ({
        photo, video: photo.media_type === "video", name: photo.path, title: photo.path,
        detail: `${dayName(photo.when)}${photo.when.length > 10 ? `, ${photo.when.slice(11, 16)}` : ""}`,
        small: address(photo, "media-thumbnails"), large: address(photo, "media-thumbnails", "&size=large"),
        file: address(photo, "media"), download: address(photo, "media", "&download=1"),
    });

    function picture(photo) {
        const image = document.createElement("img");
        image.loading = "lazy";
        image.decoding = "async";
        image.alt = "";
        image.draggable = false;
        if (photo.media_type !== "video") {
            image.addEventListener("error", () => { image.src = address(photo, "media"); }, {once: true});
        }
        image.src = address(photo, "media-thumbnails");
        return image;
    }

    function tile(photo, list) {
        const element = document.createElement("button");
        element.type = "button";
        element.className = "photo-tile";
        element.setAttribute("aria-label", `${photo.media_type === "video" ? "Film" : "Photo"}, ${dayName(photo.when)}, ${photo.path}`);
        element.append(picture(photo));
        if (photo.media_type === "video") {
            const mark = document.createElement("span");
            mark.className = "photo-film";
            mark.textContent = "▶";
            element.append(mark);
        }
        photo.tile = element;

        // Holding a photo starts choosing, as in the gallery of a phone.
        let timer = 0;
        let held = false;
        const release = () => window.clearTimeout(timer);
        element.addEventListener("pointerdown", (event) => {
            held = false;
            if (event.pointerType !== "mouse" && !selecting) {
                timer = window.setTimeout(() => {
                    held = true;
                    choose(true);
                    mark(photo, true);
                }, HOLD_MS);
            }
        });
        for (const name of ["pointerup", "pointercancel", "pointerleave"]) {
            element.addEventListener(name, release);
        }
        element.addEventListener("contextmenu", (event) => (held || selecting) && event.preventDefault());
        element.addEventListener("click", () => {
            if (held) {
                held = false;
            } else if (selecting) {
                mark(photo, !selected.has(photo.path));
            } else {
                view(list, photo);
            }
        });
        return element;
    }

    function view(list, photo) {
        const actions = [{label: "+ Album", title: "Add to an album", run: (shown, _, viewer) => {
            viewer.close();
            pickAlbum([shown.photo]);
        }}, {label: "Delete", title: "Delete from the server", run: async (shown, _, viewer) => {
            if (window.confirm(`Permanently delete “${shown.name}” from the server?`)) {
                await guarded(erase)([shown.photo]);
                if (!photos.includes(shown.photo)) {
                    viewer.remove(shown);
                }
            }
        }}];
        window.PhotoViewer.open(list.map(item), list.indexOf(photo), {
            actions,
            onClose: (last) => last?.photo.tile?.scrollIntoView({block: "nearest"}),
        });
    }

    // ---- Choosing ----

    function choose(on) {
        selecting = on;
        document.body.classList.toggle("is-selecting", on);
        find("photos-select").textContent = on ? "Cancel" : "Select";
        find("album-select").textContent = on ? "Cancel" : "Select";
        if (!on) {
            selected.forEach((photo) => photo.tile?.removeAttribute("aria-pressed"));
            selected.clear();
        }
        showBar();
    }

    function mark(photo, on) {
        if (on) {
            selected.set(photo.path, photo);
        } else {
            selected.delete(photo.path);
        }
        photo.tile.setAttribute("aria-pressed", String(on));
        showBar();
    }

    function showBar() {
        const count = selected.size;
        bar.hidden = !selecting;
        find("photos-count").textContent = count ? `${count} selected` : "Tap photos to select them";
        for (const button of bar.querySelectorAll("button:not(#bar-cancel)")) {
            button.disabled = !count;
        }
        find("bar-send").hidden = !window.PhotoViewer.canSend();
        find("bar-send").textContent = "Send";
        find("bar-cover").hidden = !album || count !== 1;
        find("bar-remove").hidden = !album;
    }

    // ---- Timeline ----

    function drawTimeline() {
        const target = find("timeline");
        const months = new Map();
        for (const photo of photos) {
            const key = photo.when.slice(0, 7);
            if (!months.has(key)) {
                months.set(key, new Map());
            }
            const days = months.get(key);
            const day = photo.when.slice(0, 10);
            days.set(day, [...(days.get(day) || []), photo]);
        }
        const parts = [];
        month.replaceChildren();
        for (const [key, days] of months) {
            const heading = document.createElement("h2");
            heading.className = "photos-month";
            heading.id = `month-${key}`;
            heading.textContent = monthName(`${key}-01`);
            parts.push(heading);
            month.append(new Option(`${heading.textContent} (${[...days.values()].flat().length})`, heading.id));
            for (const [day, list] of days) {
                const section = document.createElement("section");
                const name = document.createElement("h3");
                const all = document.createElement("button");
                const grid = document.createElement("div");
                section.className = "photos-day";
                name.textContent = dayName(day);
                all.type = "button";
                all.textContent = "Whole day";
                all.addEventListener("click", () => {
                    const on = list.some((photo) => !selected.has(photo.path));
                    list.forEach((photo) => mark(photo, on));
                });
                name.append(all);
                grid.className = "photos-grid";
                grid.append(...list.map((photo) => tile(photo, photos)));
                section.append(name, grid);
                parts.push(section);
            }
        }
        if (!parts.length) {
            const empty = document.createElement("p");
            empty.textContent = "No photos yet. Upload some, or turn on photo upload in the Android app.";
            parts.push(empty);
        }
        target.replaceChildren(...parts);
        month.parentElement.hidden = !photos.length;
    }

    async function loadTimeline() {
        photos = prepare((await ask("/api/photos")).photos).sort((a, b) => (a.when < b.when ? 1 : a.when > b.when ? -1 : b.modified_at - a.modified_at));
        facts.textContent = amount(photos);
        drawTimeline();
    }

    // ---- Albums ----

    function card(entry) {
        const link = document.createElement("a");
        const cover = document.createElement("div");
        const name = document.createElement("strong");
        const detail = document.createElement("span");
        link.className = "album-card";
        link.href = `#album-${entry.id}`;
        cover.append(entry.cover ? picture(entry.cover) : "Empty");
        name.textContent = entry.name;
        detail.textContent = `${entry.count} ${entry.count === 1 ? "item" : "items"}${entry.share ? " · shared" : ""}`;
        link.append(cover, name, detail);
        return link;
    }

    async function loadAlbums() {
        const {albums} = await ask("/api/albums");
        facts.textContent = albums.length ? `${albums.length} ${albums.length === 1 ? "album" : "albums"}` : "No albums yet";
        find("albums").replaceChildren(...albums.map(card));
    }

    /** An album tells a story: the oldest photo comes first. */
    async function loadAlbum(id) {
        const found = await ask(`/api/albums/${id}`);
        album = {...found, photos: prepare(found.photos).sort((a, b) => (a.when < b.when ? -1 : a.when > b.when ? 1 : a.modified_at - b.modified_at))};
        title.textContent = album.name;
        const first = album.photos[0];
        const last = album.photos.at(-1);
        const dates = first ? [...new Set([first, last].map((photo) => written(photo.when, {day: "numeric", month: "short", year: "numeric"})))].join(" – ") : "";
        facts.textContent = [amount(album.photos), dates, album.share && "shared by link"].filter(Boolean).join(" · ");
        find("album-zip").href = `/api/albums/${id}/zip`;
        find("album-zip").hidden = !first;
        find("album-select").hidden = !first;
        find("album-photos").replaceChildren(...album.photos.map((photo) => tile(photo, album.photos)));
        if (!first) {
            find("album-photos").textContent = "Open the Timeline, select photos and choose “Add to album”.";
        }
    }

    let afterDialog = null;

    /** `choices`: albums to pick from; without them only the name is asked. */
    function askAlbum({heading, save, name = "", choices = [], pick, done}) {
        find("album-dialog-title").textContent = heading;
        find("album-save").textContent = save;
        find("album-name").value = name;
        find("album-name-label").textContent = choices.length ? "Or make a new one" : "Name";
        find("album-error").hidden = true;
        find("album-choices").replaceChildren(...choices.map((entry) => {
            const button = document.createElement("button");
            button.type = "button";
            button.textContent = `${entry.name} (${entry.count})`;
            button.addEventListener("click", () => finishDialog(() => pick(entry)));
            return button;
        }));
        afterDialog = done;
        find("album-dialog").showModal();
        if (!choices.length) {
            find("album-name").focus();
        }
    }

    async function finishDialog(work) {
        try {
            await work();
            find("album-dialog").close();
        } catch (error) {
            find("album-error").textContent = error.message;
            find("album-error").hidden = false;
        }
    }

    const pickAlbum = guarded(async (chosen) => {
        const paths = chosen.map((photo) => photo.path);
        const {albums} = await ask("/api/albums");
        const finish = async (id) => {
            choose(false);
            location.hash = `album-${id}`;
            if (album?.id === id) {
                await loadAlbum(id);
            }
        };
        askAlbum({
            heading: "Add to album", save: "Create and add", choices: albums.filter((entry) => entry.id !== album?.id),
            pick: async (entry) => {
                await ask(`/api/albums/${entry.id}/photos`, "POST", {add: paths});
                await finish(entry.id);
            },
            done: async (name) => finish((await ask("/api/albums", "POST", {name, photos: paths})).id),
        });
    });

    async function erase(chosen) {
        for (const photo of chosen) {
            await ask(`/api/media/${encodeURIComponent(photo.path)}`, "DELETE");
            const same = (other) => other.path === photo.path;
            for (const list of [photos, album?.photos || []]) {
                const at = list.findIndex(same);
                if (at >= 0) {
                    list[at].tile?.remove();
                    list.splice(at, 1);
                }
            }
        }
        facts.textContent = amount(album ? album.photos : photos);
        find("timeline").querySelectorAll(".photos-day").forEach((day) => !day.querySelector(".photo-tile") && day.remove());
    }

    // ---- The link of an album ----

    function showLink() {
        const share = album.share;
        find("link-current").hidden = !share;
        find("link-stop").hidden = !share;
        find("link-create").textContent = share ? "Replace link" : "Create link";
        if (share) {
            const until = new Date(share.expires_at).toLocaleDateString("en-GB", {day: "numeric", month: "long", year: "numeric"});
            find("link-current").textContent = `Shared until ${until} · opened ${share.views} ${share.views === 1 ? "time" : "times"}. A new link replaces this one.`;
        }
    }

    const inLink = (work) => async (event) => {
        event.preventDefault();
        find("link-error").hidden = true;
        try {
            await work();
        } catch (error) {
            find("link-error").textContent = error.message;
            find("link-error").hidden = false;
        }
    };

    find("album-share").addEventListener("click", () => {
        find("link-made").hidden = true;
        find("link-error").hidden = true;
        showLink();
        find("link-dialog").showModal();
    });
    find("link-form").addEventListener("submit", inLink(async () => {
        const made = await ask(`/api/albums/${album.id}/share`, "POST", {
            expiry_hours: Number(find("link-expiry").value), allow_download: find("link-download").checked,
        });
        find("link-url").value = new URL(made.url, location.origin).href;
        find("link-made").hidden = false;
        await loadAlbum(album.id);
        showLink();
        find("link-url").select();
    }));
    find("link-copy").addEventListener("click", async () => {
        find("link-url").select();
        await navigator.clipboard?.writeText(find("link-url").value).catch(() => {});
        find("link-copy").textContent = "Copied";
        window.setTimeout(() => { find("link-copy").textContent = "Copy"; }, 1500);
    });
    find("link-stop").addEventListener("click", inLink(async () => {
        await ask(`/api/albums/${album.id}/share`, "DELETE");
        find("link-made").hidden = true;
        await loadAlbum(album.id);
        showLink();
    }));
    find("link-close").addEventListener("click", () => find("link-dialog").close());

    // ---- Buttons ----

    find("album-form").addEventListener("submit", (event) => {
        event.preventDefault();
        finishDialog(() => afterDialog(find("album-name").value));
    });
    find("album-cancel").addEventListener("click", () => find("album-dialog").close());
    find("album-new").addEventListener("click", () => askAlbum({
        heading: "New album", save: "Create",
        done: async (name) => { location.hash = `album-${(await ask("/api/albums", "POST", {name})).id}`; },
    }));
    find("album-rename").addEventListener("click", () => askAlbum({
        heading: "Rename album", save: "Rename", name: album.name,
        done: async (name) => {
            await ask(`/api/albums/${album.id}`, "PATCH", {name});
            await loadAlbum(album.id);
        },
    }));
    find("album-delete").addEventListener("click", guarded(async () => {
        if (window.confirm(`Delete the album “${album.name}”? The photos stay in the library.`)) {
            await ask(`/api/albums/${album.id}`, "DELETE");
            location.hash = "albums";
        }
    }));
    for (const id of ["photos-select", "album-select"]) {
        find(id).addEventListener("click", () => choose(!selecting));
    }
    month.addEventListener("change", () => find(month.value)?.scrollIntoView({behavior: "smooth"}));

    find("bar-cancel").addEventListener("click", () => choose(false));
    find("bar-add").addEventListener("click", () => pickAlbum([...selected.values()]));
    find("bar-cover").addEventListener("click", guarded(async () => {
        await ask(`/api/albums/${album.id}`, "PATCH", {cover: [...selected.keys()][0]});
        choose(false);
        say("The cover was changed.");
    }));
    find("bar-remove").addEventListener("click", guarded(async () => {
        await ask(`/api/albums/${album.id}/photos`, "POST", {remove: [...selected.keys()]});
        choose(false);
        await loadAlbum(album.id);
    }));
    find("bar-delete").addEventListener("click", guarded(async () => {
        const chosen = [...selected.values()];
        if (window.confirm(`Permanently delete ${chosen.length} ${chosen.length === 1 ? "item" : "items"} from the server?`)) {
            choose(false);
            await erase(chosen);
        }
    }));
    find("bar-send").addEventListener("click", guarded(async () => {
        const button = find("bar-send");
        if (selected.size > MOST_SENT) {
            throw new Error(`Send at most ${MOST_SENT} photos at once, or download the album as a .zip file.`);
        }
        try {
            const result = await window.PhotoViewer.send([...selected.values()].map(item), (done, all) => { button.textContent = `Preparing ${done + 1}/${all}`; });
            button.textContent = result === "again" ? "Tap again" : "Send";
        } catch (error) {
            button.textContent = "Send";
            throw error;
        }
    }));

    // ---- Which view ----

    const route = guarded(async () => {
        const id = Number(location.hash.match(/^#album-(\d+)$/)?.[1] || 0);
        const linked = location.hash.match(/^#photo=(.+)$/)?.[1];
        const name = id ? "album" : location.hash === "#albums" ? "albums" : "timeline";
        album = null;
        choose(false);
        title.textContent = "Photos";
        for (const [key, element] of Object.entries(views)) {
            element.hidden = key !== name;
        }
        for (const tab of document.querySelectorAll("[data-tab]")) {
            tab.toggleAttribute("aria-current", tab.dataset.tab === (id ? "albums" : name));
        }
        if (name === "timeline") {
            await loadTimeline();
            if (linked) {
                const path = decodeURIComponent(linked);
                const photo = photos.find((entry) => entry.path === path);
                // So that a reload shows the timeline, not this photo again.
                history.replaceState(null, "", "#timeline");
                if (!photo) {
                    throw new Error("This photo is no longer in the library.");
                }
                view(photos, photo);
            }
        } else if (name === "albums") {
            await loadAlbums();
        } else {
            await loadAlbum(id);
        }
    });

    window.addEventListener("hashchange", route);
    route();
})();
