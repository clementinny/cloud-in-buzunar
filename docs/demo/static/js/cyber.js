// CloudInBuzunar // NEON GRID: efecte vizuale. Nu atinge logica paginilor.
(() => {
    "use strict";

    const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const finePointer = window.matchMedia("(pointer: fine)").matches;
    const GLYPHS = "アイウエオカキクケコサシスセソタチツテト0123456789ABCDEF<>/\\|#$%&*+=";

    function randomGlyph() {
        return GLYPHS[Math.floor(Math.random() * GLYPHS.length)];
    }

    // ---- Ecran de pornire: o dată pe sesiune de browser. ----
    function boot() {
        let seen = false;
        try {
            seen = sessionStorage.getItem("cyber-boot") === "1";
            sessionStorage.setItem("cyber-boot", "1");
        } catch (error) {
            seen = true;
        }
        if (seen || reduceMotion) {
            return;
        }

        const overlay = document.createElement("div");
        overlay.id = "cyber-boot";
        overlay.setAttribute("aria-hidden", "true");
        const screen = document.createElement("pre");
        const bar = document.createElement("div");
        bar.className = "cyber-boot-bar";
        overlay.append(screen, bar);
        document.body.append(overlay);

        const lines = [
            "CLOUDINBUZUNAR // NEON GRID OS v8.0",
            "> kernel: aarch64 · snapdragon 675 ........ OK",
            "> runtime: rust / axum / tokio ............ OK",
            "> garbage collector ....................... NONE",
            "> tls tunnel · tailscale mesh ............. LINKED",
            "> crypto: aes-gcm · argon2 ................ ARMED",
            "> mounting /cloud ......................... OK",
            "",
            "ACCESS GRANTED_",
        ];
        let line = 0;
        let char = 0;
        let finished = false;

        function finish() {
            if (finished) {
                return;
            }
            finished = true;
            overlay.classList.add("is-done");
            window.setTimeout(() => overlay.remove(), 450);
        }

        function type() {
            if (finished) {
                return;
            }
            if (line >= lines.length) {
                window.setTimeout(finish, 260);
                return;
            }
            const current = lines[line];
            char = Math.min(current.length, char + 4);
            const done = lines.slice(0, line).join("\n");
            screen.textContent = (done ? `${done}\n` : "") + current.slice(0, char);
            if (char >= current.length) {
                line += 1;
                char = 0;
            }
            window.setTimeout(type, 16);
        }

        overlay.addEventListener("click", finish);
        document.addEventListener("keydown", finish, { once: true });
        window.setTimeout(finish, 2600);
        type();
    }

    // ---- Text „decriptat” pentru titlurile statice. ----
    function scramble(element, delay) {
        if (element.childNodes.length !== 1 || element.firstChild.nodeType !== Node.TEXT_NODE) {
            return;
        }
        const original = element.textContent;
        if (!original.trim() || original.length > 80) {
            return;
        }
        let frame = 0;
        const total = 18;
        let last = original;

        function step() {
            if (element.textContent !== last) {
                return; // pagina a schimbat textul între timp: nu-l atingem.
            }
            frame += 1;
            const reveal = Math.floor((frame / total) * original.length);
            last = Array.from(original, (letter, index) => {
                if (index < reveal || letter === " ") {
                    return letter;
                }
                return randomGlyph();
            }).join("");
            if (frame >= total) {
                last = original;
            }
            element.textContent = last;
            if (frame < total) {
                window.setTimeout(step, 32);
            }
        }

        window.setTimeout(step, delay);
    }

    // ---- Ploaie digitală pe canvas, ieftină: ~16 cadre/s, oprită în fundal. ----
    function rain() {
        if (reduceMotion) {
            return;
        }
        const canvas = document.createElement("canvas");
        canvas.id = "cyber-rain";
        canvas.setAttribute("aria-hidden", "true");
        document.body.prepend(canvas);
        const context = canvas.getContext("2d", { alpha: true });
        if (!context) {
            return;
        }

        const size = 16;
        let columns = [];
        let width = 0;
        let height = 0;
        let timer = 0;

        function resize() {
            const ratio = Math.min(window.devicePixelRatio || 1, 1.5);
            width = window.innerWidth;
            height = window.innerHeight;
            canvas.width = Math.floor(width * ratio);
            canvas.height = Math.floor(height * ratio);
            context.setTransform(ratio, 0, 0, ratio, 0, 0);
            const count = Math.ceil(width / (size * 1.6));
            columns = Array.from({ length: count }, () => Math.random() * -height / size);
        }

        function draw() {
            context.fillStyle = "rgba(5, 1, 13, 0.18)";
            context.fillRect(0, 0, width, height);
            context.font = `${size - 2}px ui-monospace, Consolas, monospace`;
            columns.forEach((y, index) => {
                const x = index * size * 1.6;
                const head = Math.random() > 0.985;
                context.fillStyle = head ? "#fcee0a" : index % 5 === 0 ? "#ff2bd6" : "#00f0ff";
                context.fillText(randomGlyph(), x, y * size);
                columns[index] = y * size > height && Math.random() > 0.975 ? 0 : y + 1;
            });
        }

        function start() {
            if (!timer) {
                timer = window.setInterval(draw, 62);
            }
        }

        function stop() {
            window.clearInterval(timer);
            timer = 0;
        }

        resize();
        start();
        let resizeTimer = 0;
        window.addEventListener("resize", () => {
            window.clearTimeout(resizeTimer);
            resizeTimer = window.setTimeout(resize, 150);
        });
        document.addEventListener("visibilitychange", () => {
            if (document.hidden) {
                stop();
            } else {
                start();
            }
        });
    }

    // ---- HUD: ceas și starea conexiunii. ----
    function hud() {
        const element = document.createElement("div");
        element.id = "cyber-hud";
        element.setAttribute("aria-hidden", "true");
        const dot = document.createElement("i");
        const label = document.createElement("span");
        element.append(dot, label);
        document.body.append(element);

        function update() {
            const online = navigator.onLine !== false;
            element.classList.toggle("is-offline", !online);
            const time = new Date().toLocaleTimeString("en-GB", { hour12: false });
            label.textContent = `${online ? "LINK SECURE" : "NO SIGNAL"} // ${time}`;
        }

        update();
        window.setInterval(update, 1000);
        window.addEventListener("online", update);
        window.addEventListener("offline", update);
    }

    // ---- Lumina care urmărește cursorul și înclinarea cardurilor. ----
    function pointer() {
        if (!finePointer || reduceMotion) {
            return;
        }
        let queued = false;
        let x = 0;
        let y = 0;
        window.addEventListener("pointermove", (event) => {
            x = event.clientX;
            y = event.clientY;
            if (queued) {
                return;
            }
            queued = true;
            window.requestAnimationFrame(() => {
                queued = false;
                document.body.style.setProperty("--mx", `${x}px`);
                document.body.style.setProperty("--my", `${y}px`);
            });
        }, { passive: true });

        document.addEventListener("pointermove", (event) => {
            const card = event.target instanceof Element ? event.target.closest("article") : null;
            if (!card) {
                return;
            }
            const box = card.getBoundingClientRect();
            const dx = (event.clientX - box.left) / box.width - 0.5;
            const dy = (event.clientY - box.top) / box.height - 0.5;
            card.style.transform = `perspective(700px) rotateX(${(-dy * 6).toFixed(2)}deg) rotateY(${(dx * 8).toFixed(2)}deg) translateY(-3px)`;
        }, { passive: true });

        document.addEventListener("pointerout", (event) => {
            const card = event.target instanceof Element ? event.target.closest("article") : null;
            if (card && !card.contains(event.relatedTarget)) {
                card.style.transform = "";
            }
        });
    }

    function init() {
        const meta = document.querySelector('meta[name="theme-color"]');
        if (meta) {
            meta.setAttribute("content", "#05010d");
        }
        boot();
        rain();
        hud();
        pointer();
        if (!reduceMotion) {
            document.querySelectorAll("h1, section > h2").forEach((element, index) => {
                scramble(element, 120 + index * 70);
            });
        }
    }

    if (document.readyState === "loading") {
        document.addEventListener("DOMContentLoaded", init);
    } else {
        init();
    }
})();
