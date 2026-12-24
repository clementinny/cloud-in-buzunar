// Questions about this server, on the AI page: the exact data at once, then the model's words.
// Shares the page's state (messages, setBusyState, ...) with ai.js, which is loaded first.
(() => {
    "use strict";

    const WORDS_KEY = "cloud-ask-words";
    const box = document.querySelector("#ai-server");
    const about = document.querySelector("#ai-about-server");
    const words = document.querySelector("#ai-words");
    const examples = document.querySelector("#ai-examples");
    const stopButton = document.querySelector("#ai-stop-button");
    const placeholder = promptInput.placeholder;
    let control = null;

    const make = (tag, className = "", text = "") => {
        const element = document.createElement(tag);
        element.className = className;
        element.textContent = text;
        return element;
    };

    try {
        words.checked = localStorage.getItem(WORDS_KEY) !== "no";
    } catch {
        // Private browsing: the choice lasts until the page is closed.
    }
    words.addEventListener("change", () => {
        try {
            localStorage.setItem(WORDS_KEY, words.checked ? "yes" : "no");
        } catch {
            // As above.
        }
    });

    function show() {
        examples.hidden = !about.checked;
        words.parentElement.hidden = !about.checked;
        promptInput.placeholder = about.checked ? "What happened today? · Ce s-a vorbit aseară?" : placeholder;
        promptInput.maxLength = about.checked ? 300 : 2000;
    }
    about.addEventListener("change", show);

    async function post(path, message) {
        return fetch(path, {
            method: "POST", headers: {"Content-Type": "application/json"},
            body: JSON.stringify({message}), signal: control.signal,
        });
    }

    const atEnd = () => { messagesContainer.scrollTop = messagesContainer.scrollHeight; };

    function answerBox(facts) {
        const article = make("article", "ai-message ai-message-assistant ai-facts");
        const list = make("ul");
        for (const line of facts.lines) {
            const item = make("li");
            if (line.link) {
                const link = make("a", "", line.text);
                link.href = line.link;
                link.title = line.link.startsWith("/day") ? "Play this moment" : "Open";
                item.append(link);
            } else {
                item.textContent = line.text;
            }
            list.append(item);
        }
        article.append(make("p", "ai-message-label", "From the server"), make("strong", "", facts.title), list);
        return article;
    }

    /** The model's own sentence, written as it comes. */
    async function tell(message, article) {
        const label = make("p", "ai-message-label", "Qwen, in words");
        const text = make("p", "ai-message-content is-writing", aiOnline
            ? "Reading the data…"
            : "Starting the model, then reading the data. This takes a minute or two…");
        article.append(label, text);
        atEnd();
        let written = "";
        try {
            const response = await post("/api/ai/ask", message);
            if (!response.ok) {
                throw new Error((await response.json().catch(() => ({}))).error || `The server answered ${response.status}.`);
            }
            aiOnline = true;
            const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
            for (;;) {
                const {done, value} = await reader.read();
                if (done) {
                    break;
                }
                written += value;
                text.textContent = written.trimStart();
                atEnd();
            }
        } catch (error) {
            if (error.name === "AbortError") {
                text.textContent = written ? `${written.trim()} …` : "Stopped.";
            } else {
                text.textContent = `${written}\n${error.message}`.trim();
            }
        }
        text.classList.remove("is-writing");
        article.append(make("p", "ai-facts-note", "The lines above are exact. The words of a small model can be wrong."));
        atEnd();
    }

    aiForm.addEventListener("submit", async (event) => {
        if (!about.checked || box.hidden) {
            return;
        }
        event.preventDefault();
        event.stopImmediatePropagation();
        const message = promptInput.value.trim();
        if (!message || requestIsRunning) {
            return;
        }
        control = new AbortController();
        promptInput.value = "";
        aiError.hidden = true;
        messages.push({role: "user", element: createMessageElement({role: "user", content: message})});
        renderMessages();
        setBusyState(true);
        generationStatus.hidden = true;
        stopButton.hidden = false;
        try {
            const response = await post("/api/ai/facts", message);
            const facts = await readJsonResponse(response);
            const article = answerBox(facts);
            messages.push({role: "assistant", element: article});
            renderMessages();
            if (words.checked) {
                await tell(message, article);
                await loadAiStatus();
            }
        } catch (error) {
            if (error.name !== "AbortError") {
                aiError.textContent = error.message;
                aiError.hidden = false;
            }
        } finally {
            control = null;
            stopButton.hidden = true;
            generationStatus.textContent = "";
            setBusyState(false);
            promptInput.focus();
        }
    }, {capture: true});

    stopButton.addEventListener("click", () => control?.abort());
    examples.addEventListener("click", (event) => {
        const button = event.target.closest("button");
        if (button && !requestIsRunning) {
            promptInput.value = button.textContent;
            aiForm.requestSubmit();
        }
    });

    async function start() {
        const response = await fetch("/api/auth/me");
        if (response.ok && (await response.json()).user.role === "admin") {
            box.hidden = false;
            // A link can open the page ready for such a question: /ai#server
            about.checked = location.hash === "#server";
            show();
        }
    }

    start().catch(() => {});
})();
