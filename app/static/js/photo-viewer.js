// Photos over the whole screen: swipe, arrows, zoom, slideshow, sending to another app.
//   PhotoViewer.open(items, index, {actions, onClose})
//   item: {video, title, detail, small, large, file, download, name}
//   `file`: the original, if it may be opened; `download`: its address as a download.
(() => {
    "use strict";

    const SLIDESHOW_MS = 4000;
    const MOST_ZOOM = 6;
    const calm = window.matchMedia("(prefers-reduced-motion: reduce)");

    const make = (tag, className = "", text = "") => {
        const element = document.createElement(tag);
        element.className = className;
        element.textContent = text;
        return element;
    };
    const button = (text, label, run, className = "") => {
        const element = make("button", className, text);
        element.type = "button";
        element.title = label;
        element.setAttribute("aria-label", label);
        element.addEventListener("click", (event) => {
            event.stopPropagation();
            run(element);
        });
        return element;
    };

    /** Can this browser hand files to WhatsApp, e-mail and so on? */
    const canSend = () => {
        try {
            return Boolean(navigator.canShare?.({files: [new File(["x"], "x.jpg", {type: "image/jpeg"})]}));
        } catch {
            return false;
        }
    };

    let prepared = null;

    /** Opens the phone's own share sheet with the files. Returns "sent", "again" (tap once more) or "". */
    async function send(items, progress = () => {}) {
        const key = items.map((item) => item.file || item.large).join("\n");
        if (prepared?.key !== key) {
            const files = [];
            for (const item of items) {
                progress(files.length, items.length);
                const response = await fetch(item.file || item.large);
                if (!response.ok) {
                    throw new Error("One of the files could not be read.");
                }
                const blob = await response.blob();
                const type = item.file ? blob.type || (item.video ? "video/mp4" : "image/jpeg") : "image/jpeg";
                files.push(new File([blob], item.name || `photo-${files.length + 1}.jpg`, {type}));
            }
            prepared = {key, files};
        }
        if (!navigator.canShare({files: prepared.files})) {
            prepared = null;
            throw new Error("This phone cannot send these files. Try fewer, or download them.");
        }
        try {
            await navigator.share({files: prepared.files});
        } catch (error) {
            if (error.name === "NotAllowedError") {
                // The files took so long that the browser wants a fresh tap.
                return "again";
            }
            prepared = null;
            if (error.name === "AbortError") {
                return "";
            }
            throw error;
        }
        prepared = null;
        return "sent";
    }

    function open(items, start, {actions = [], onClose = () => {}} = {}) {
        let index = start;
        let timer = 0;
        let closed = false;
        const slides = new Map();
        const before = document.activeElement;
        const box = make("div", "pv");
        const strip = make("div", "pv-strip");
        const bar = make("div", "pv-bar");
        const text = make("div", "pv-text");
        const title = make("strong");
        const detail = make("span");
        text.append(title, detail);
        box.tabIndex = -1;
        box.setAttribute("role", "dialog");
        box.setAttribute("aria-modal", "true");
        box.setAttribute("aria-label", "Photo viewer");

        const play = button("▶", "Slideshow", () => (timer ? pause() : run()));
        const sendButton = button("Send", "Send with another app", async (element) => {
            pause();
            try {
                element.textContent = "…";
                element.textContent = await send([items[index]]) === "again" ? "Tap again" : "Send";
            } catch (error) {
                element.textContent = "Send";
                detail.textContent = error.message;
            }
        });
        const download = button("↓", "Download", () => {
            const link = make("a");
            link.href = items[index].download;
            link.download = items[index].name || "";
            link.click();
        });
        const own = actions.map(({label, title: hint, run: action}) => button(label, hint || label, () => {
            pause();
            action(items[index], index, api);
        }));
        const previous = button("‹", "Previous", () => { pause(); go(-1); }, "pv-side pv-previous");
        const next = button("›", "Next", () => { pause(); go(1); }, "pv-side pv-next");
        const tools = make("div", "pv-tools");
        tools.append(play, sendButton, download, ...own);
        bar.append(button("✕", "Close", () => close()), text, tools);
        box.append(strip, bar, previous, next);

        // ---- Slides ----

        function slide(at) {
            if (slides.has(at)) {
                return slides.get(at);
            }
            const item = items[at];
            const element = make("div", "pv-slide");
            element.style.left = `${at * 100}%`;
            const found = {element, item, scale: 1, x: 0, y: 0, zoom: null, video: null, original: false};
            if (item.video) {
                found.video = make("video");
                found.video.controls = true;
                found.video.playsInline = true;
                found.video.preload = "none";
                found.video.poster = item.large;
                found.video.src = item.file;
                element.append(found.video);
            } else {
                found.zoom = make("div", "pv-zoom");
                const small = make("img");
                const large = make("img", "pv-large");
                small.alt = item.title;
                large.alt = "";
                large.addEventListener("load", () => large.classList.add("is-ready"));
                large.addEventListener("error", () => {
                    if (item.file && !found.original) {
                        found.original = true;
                        large.src = item.file;
                    }
                });
                small.src = item.small;
                large.src = item.large;
                found.large = large;
                found.zoom.append(small, large);
                element.append(found.zoom);
            }
            slides.set(at, found);
            strip.append(element);
            return found;
        }

        function place(offset = 0, moving = false) {
            strip.classList.toggle("is-moving", moving);
            strip.style.transform = `translateX(calc(${-index * 100}% + ${offset}px))`;
        }

        function show() {
            for (const [at, old] of slides) {
                if (Math.abs(at - index) > 1) {
                    old.video?.pause();
                    old.element.remove();
                    slides.delete(at);
                } else if (at !== index) {
                    old.video?.pause();
                    zoomTo(old, 1, 0, 0);
                }
            }
            for (const at of [index, index + 1, index - 1]) {
                if (at >= 0 && at < items.length) {
                    slide(at);
                }
            }
            const item = items[index];
            title.textContent = item.title;
            detail.textContent = [item.detail, `${index + 1} of ${items.length}`].filter(Boolean).join(" · ");
            previous.hidden = index === 0;
            next.hidden = index === items.length - 1;
            download.hidden = !item.download;
            sendButton.hidden = !canSend() || (item.video && !item.file);
            sendButton.textContent = "Send";
        }

        function go(step, around = false) {
            let wanted = index + step;
            if (around) {
                wanted = (wanted + items.length) % items.length;
            }
            const changed = wanted >= 0 && wanted < items.length && wanted !== index;
            if (changed) {
                index = wanted;
                show();
            }
            place(0, !calm.matches);
        }

        // ---- Zoom ----

        function zoomTo(target, scale, x, y) {
            if (!target.zoom) {
                return;
            }
            const {width, height} = box.getBoundingClientRect();
            target.scale = Math.min(MOST_ZOOM, Math.max(1, scale));
            target.x = Math.min(0, Math.max(width * (1 - target.scale), x));
            target.y = Math.min(0, Math.max(height * (1 - target.scale), y));
            target.zoom.style.transform = `translate(${target.x}px, ${target.y}px) scale(${target.scale})`;
            // Enlarged, the screen-sized copy is not enough.
            if (target.scale > 1.3 && target.item.file && !target.original) {
                target.original = true;
                const sharp = new Image();
                sharp.addEventListener("load", () => { target.large.src = sharp.src; }, {once: true});
                sharp.src = target.item.file;
            }
        }

        function zoomAt(scale, clientX, clientY) {
            const target = slide(index);
            const wanted = Math.min(MOST_ZOOM, Math.max(1, scale));
            const ratio = wanted / target.scale;
            zoomTo(target, wanted, clientX - (clientX - target.x) * ratio, clientY - (clientY - target.y) * ratio);
        }

        // ---- Fingers and mouse ----

        const fingers = new Map();
        let drag = null;
        let lastTap = {at: 0, x: 0, y: 0};
        let quietTimer = 0;

        const spread = () => {
            const [a, b] = [...fingers.values()];
            return {distance: Math.hypot(a.x - b.x, a.y - b.y) || 1, x: (a.x + b.x) / 2, y: (a.y + b.y) / 2};
        };

        box.addEventListener("pointerdown", (event) => {
            if (event.button !== 0 || event.target.closest("button, video")) {
                return;
            }
            pause();
            fingers.set(event.pointerId, {x: event.clientX, y: event.clientY});
            box.setPointerCapture(event.pointerId);
            const target = slide(index);
            if (fingers.size === 2) {
                place(0, true);
                drag = {pinch: spread(), scale: target.scale};
            } else if (fingers.size === 1) {
                drag = {x: event.clientX, y: event.clientY, fromX: target.x, fromY: target.y, at: event.timeStamp, way: ""};
            }
        });

        box.addEventListener("pointermove", (event) => {
            wakeBar();
            if (!fingers.has(event.pointerId) || !drag) {
                return;
            }
            fingers.set(event.pointerId, {x: event.clientX, y: event.clientY});
            const target = slide(index);
            if (drag.pinch) {
                if (fingers.size === 2) {
                    const now = spread();
                    zoomAt(drag.scale * now.distance / drag.pinch.distance, now.x, now.y);
                    drag.moved = true;
                }
                return;
            }
            const [dx, dy] = [event.clientX - drag.x, event.clientY - drag.y];
            if (!drag.way && Math.hypot(dx, dy) > 8) {
                drag.way = target.scale > 1 ? "pan" : Math.abs(dx) > Math.abs(dy) ? "side" : "down";
            }
            if (drag.way === "pan") {
                zoomTo(target, target.scale, drag.fromX + dx, drag.fromY + dy);
            } else if (drag.way === "side") {
                const edge = (dx > 0 && index === 0) || (dx < 0 && index === items.length - 1);
                place(edge ? dx / 3 : dx);
            }
        });

        function lift(event) {
            if (!fingers.delete(event.pointerId) || !drag) {
                return;
            }
            const done = drag;
            if (done.pinch) {
                if (!fingers.size) {
                    drag = null;
                }
                return;
            }
            drag = null;
            const [dx, dy] = [event.clientX - done.x, event.clientY - done.y];
            const quick = event.timeStamp - done.at < 300;
            if (done.way === "side") {
                const far = Math.abs(dx) > box.clientWidth / 4 || (quick && Math.abs(dx) > 30);
                go(event.type === "pointerup" && far ? -Math.sign(dx) : 0);
            } else if (done.way === "down" && dy > 110 && event.type === "pointerup") {
                close();
            } else if (!done.way && event.type === "pointerup") {
                tap(event);
            }
        }
        box.addEventListener("pointerup", lift);
        box.addEventListener("pointercancel", lift);

        function tap(event) {
            const again = event.timeStamp - lastTap.at < 320 && Math.hypot(event.clientX - lastTap.x, event.clientY - lastTap.y) < 40;
            lastTap = {at: again ? 0 : event.timeStamp, x: event.clientX, y: event.clientY};
            if (again) {
                zoomAt(slide(index).scale > 1 ? 1 : 2.5, event.clientX, event.clientY);
            } else if (event.pointerType !== "mouse") {
                box.classList.toggle("is-quiet");
            }
        }

        box.addEventListener("wheel", (event) => {
            event.preventDefault();
            pause();
            zoomAt(slide(index).scale * (event.deltaY < 0 ? 1.25 : 0.8), event.clientX, event.clientY);
        }, {passive: false});

        /** With a mouse, the buttons fade when it rests. */
        function wakeBar() {
            if (!window.matchMedia("(pointer: fine)").matches) {
                return;
            }
            box.classList.remove("is-quiet");
            window.clearTimeout(quietTimer);
            quietTimer = window.setTimeout(() => {
                if (!box.contains(document.activeElement) || document.activeElement === box) {
                    box.classList.add("is-quiet");
                }
            }, 3000);
        }

        // ---- Slideshow, keys, closing ----

        function run() {
            play.textContent = "❚❚";
            box.focus();
            const step = () => {
                const {video} = slide(index);
                if (video && !video.paused && !video.ended) {
                    return;
                }
                go(1, true);
            };
            timer = window.setInterval(step, SLIDESHOW_MS);
        }

        function pause() {
            window.clearInterval(timer);
            timer = 0;
            play.textContent = "▶";
        }

        function keys(event) {
            const steps = {ArrowLeft: -1, ArrowRight: 1, Home: -items.length, End: items.length};
            if (event.key === "Escape") {
                close();
            } else if (event.key in steps && event.target.tagName !== "VIDEO") {
                pause();
                const step = steps[event.key];
                go(Math.abs(step) === 1 ? step : step < 0 ? -index : items.length - 1 - index);
            } else if (event.key === " " && (event.target === box)) {
                if (timer) { pause(); } else { run(); }
            } else if (event.key === "Tab") {
                const stops = [...box.querySelectorAll("button:not([hidden]), video")];
                const at = stops.indexOf(document.activeElement);
                stops[(at + (event.shiftKey ? -1 : 1) + stops.length) % stops.length]?.focus();
            } else {
                return;
            }
            event.preventDefault();
        }

        function finish() {
            if (closed) {
                return;
            }
            closed = true;
            pause();
            window.clearTimeout(quietTimer);
            window.removeEventListener("popstate", finish);
            slides.forEach(({video}) => video?.pause());
            box.remove();
            document.documentElement.style.overflow = "";
            before?.focus?.({preventScroll: true});
            onClose(items[index]);
        }

        /** The phone's Back button closes the viewer, so closing it also takes that step back. */
        function close() {
            if (!closed) {
                history.back();
            }
        }

        const api = {
            close,
            /** After the item was deleted elsewhere. */
            remove(item) {
                const at = items.indexOf(item);
                if (at < 0) {
                    return;
                }
                items.splice(at, 1);
                if (!items.length) {
                    close();
                    return;
                }
                slides.forEach(({element}) => element.remove());
                slides.clear();
                index = Math.min(index, items.length - 1);
                show();
                place();
            },
        };

        box.addEventListener("keydown", keys);
        history.pushState({photo: true}, "");
        window.addEventListener("popstate", finish);
        document.documentElement.style.overflow = "hidden";
        document.body.append(box);
        show();
        place();
        box.focus();
        wakeBar();
        return api;
    }

    window.PhotoViewer = {open, send, canSend};
})();
