// Network drive: keys for connecting a computer to /dav/, and how to do it on Windows.
(() => {
    "use strict";

    const openButton = document.querySelector("#open-drive-button");
    const dialog = document.querySelector("#drive-dialog");
    const form = document.querySelector("#drive-form");
    const nameInput = document.querySelector("#drive-name");
    const createButton = document.querySelector("#drive-create-button");
    const made = document.querySelector("#drive-made");
    const message = document.querySelector("#drive-message");
    const list = document.querySelector("#drive-keys");

    async function request(path, options = {}) {
        const response = await fetch(path, {cache: "no-store", ...options});
        const payload = await response.json().catch(() => ({}));
        if (!response.ok) {
            throw new Error(payload.error || `The request failed: HTTP ${response.status}`);
        }
        return payload;
    }

    function show(text, isError = false) {
        message.textContent = text;
        message.classList.toggle("is-error", isError);
        message.hidden = !text;
    }

    function date(value) {
        return new Date(value).toLocaleString("en-GB", {dateStyle: "medium", timeStyle: "short"});
    }

    function row(key) {
        const item = document.createElement("li");
        const information = document.createElement("div");
        const name = document.createElement("strong");
        const details = document.createElement("span");
        const button = document.createElement("button");
        item.className = "share-row";
        information.className = "share-information";
        details.className = "share-details";
        button.className = "share-revoke-button";
        name.textContent = key.name;
        details.textContent = key.last_used_at ? `Last used ${date(key.last_used_at)}` : `Made ${date(key.created_at)} · not used yet`;
        button.type = "button";
        button.textContent = "Remove";
        button.addEventListener("click", async () => {
            if (!window.confirm(`Disconnect “${key.name}”? Its drive stops working.`)) {
                return;
            }
            button.disabled = true;
            try {
                await request(`/api/drive/keys/${key.id}`, {method: "DELETE"});
                await load();
            } catch (error) {
                show(error.message, true);
                button.disabled = false;
            }
        });
        information.append(name, details);
        item.append(information, button);
        return item;
    }

    async function load() {
        const {keys} = await request("/api/drive/keys");
        list.replaceChildren(...keys.map(row));
        list.previousElementSibling.hidden = keys.length === 0;
    }

    function reset() {
        made.hidden = true;
        made.querySelectorAll("input").forEach((input) => {
            input.value = "";
        });
        nameInput.value = "";
        show("");
    }

    openButton.addEventListener("click", async () => {
        reset();
        dialog.showModal();
        try {
            await load();
        } catch (error) {
            show(error.message, true);
        }
    });

    document.querySelector("#drive-close-button").addEventListener("click", () => dialog.close());
    // The key must not stay in the page after the dialog is closed.
    dialog.addEventListener("close", reset);

    form.addEventListener("submit", async (event) => {
        event.preventDefault();
        createButton.disabled = true;
        show("");
        try {
            const key = await request("/api/drive/keys", {
                method: "POST",
                headers: {"Content-Type": "application/json"},
                body: JSON.stringify({name: nameInput.value}),
            });
            document.querySelector("#drive-address").value = `${location.origin}/dav`;
            document.querySelector("#drive-user").value = key.username;
            document.querySelector("#drive-key").value = key.key;
            made.hidden = false;
            made.scrollIntoView({block: "nearest"});
            await load();
        } catch (error) {
            show(error.message, true);
        } finally {
            createButton.disabled = false;
        }
    });

    made.addEventListener("click", async (event) => {
        const button = event.target.closest("[data-copy]");
        if (!button) {
            return;
        }
        const input = document.querySelector(button.dataset.copy);
        try {
            await navigator.clipboard.writeText(input.value);
            button.textContent = "Copied";
        } catch {
            input.select();
            button.textContent = "Selected";
        }
        window.setTimeout(() => {
            button.textContent = "Copy";
        }, 1800);
    });
})();
