const loginButton = document.querySelector("#login-button");
const loginDialog = document.querySelector("#login-dialog");
const loginForm = document.querySelector("#login-form");
const closeLoginButton = document.querySelector("#close-login");
const usernameInput =
    document.querySelector("#username-input");
const passwordInput =
    document.querySelector("#password-input");
const loginError = document.querySelector("#login-error");
const openRegistrationButton = document.querySelector(
    "#open-registration",
);
const registrationDialog = document.querySelector(
    "#registration-dialog",
);
const registrationForm = document.querySelector(
    "#registration-form",
);
const registrationUsernameInput = document.querySelector(
    "#registration-username-input",
);
const registrationPasswordInput = document.querySelector(
    "#registration-password-input",
);
const registrationPasswordConfirmation = document.querySelector(
    "#registration-password-confirmation",
);
const registrationMessage = document.querySelector(
    "#registration-message",
);
const closeRegistrationButton = document.querySelector(
    "#close-registration",
);
const submitRegistrationButton = document.querySelector(
    "#submit-registration",
);
const connectionStatus = document.querySelector("#connection-status");
const filesMessage = document.querySelector("#files-message");
const fileList = document.querySelector("#file-list");

const folderToolbar =
    document.querySelector("#folder-toolbar");
const folderBreadcrumbs =
    document.querySelector("#folder-breadcrumbs");
const backFolderButton =
    document.querySelector("#back-folder-button");
const newFolderButton =
    document.querySelector("#new-folder-button");
const vaultModeSwitch =
    document.querySelector("#vault-mode-switch");
const personalVaultButton =
    document.querySelector("#personal-vault-button");
const adminVaultButton =
    document.querySelector("#admin-vault-button");
const adminVaultControls =
    document.querySelector("#admin-vault-controls");
const adminVaultSelect =
    document.querySelector("#admin-vault-select");
const folderDialog =
    document.querySelector("#folder-dialog");
const folderForm =
    document.querySelector("#folder-form");
const folderNameInput =
    document.querySelector("#folder-name-input");
const folderError =
    document.querySelector("#folder-error");
const cancelFolderButton =
    document.querySelector("#cancel-folder-button");

const renameDialog =
    document.querySelector("#rename-dialog");
const renameForm =
    document.querySelector("#rename-form");
const renameCurrentName =
    document.querySelector("#rename-current-name");
const renameNameInput =
    document.querySelector("#rename-name-input");
const renameError =
    document.querySelector("#rename-error");
const cancelRenameButton =
    document.querySelector("#cancel-rename-button");

const uploadForm = document.querySelector("#upload-form");
const dropZone = document.querySelector("#drop-zone");
const fileInput = document.querySelector("#file-input");
const uploadDetails = document.querySelector("#upload-details");
const selectedFileName =
    document.querySelector("#selected-file-name");
const selectedFileSize =
    document.querySelector("#selected-file-size");
const clearFileButton =
    document.querySelector("#clear-file-button");
const uploadButton = document.querySelector("#upload-button");
const uploadProgressWrapper =
    document.querySelector("#upload-progress-wrapper");
const uploadProgress =
    document.querySelector("#upload-progress");
const uploadPercent =
    document.querySelector("#upload-percent");
const uploadMessage =
    document.querySelector("#upload-message");
const mirrorService = document.querySelector("#mirror-service");
const dayService = document.querySelector("#day-service");
const roomService = document.querySelector("#room-service");
const robotService = document.querySelector("#robot-service");
const systemStatusService = document.querySelector(
    "#system-status-service",
);
const webWatchersService = document.querySelector(
    "#web-watchers-service",
);
const messagesService = document.querySelector(
    "#messages-service",
);
const messagesUnreadBadge = document.querySelector(
    "#messages-unread-badge",
);
const messagesSummary = document.querySelector(
    "#messages-summary",
);
const accountApprovalsService = document.querySelector(
    "#account-approvals-service",
);
const accountApprovalsSummary = document.querySelector(
    "#account-approvals-summary",
);
const registrationRequestsSection = document.querySelector(
    "#registration-requests",
);
const registrationRequestsCount = document.querySelector(
    "#registration-requests-count",
);
const registrationRequestsMessage = document.querySelector(
    "#registration-requests-message",
);
const registrationRequestsList = document.querySelector(
    "#registration-requests-list",
);
const refreshRegistrationRequestsButton = document.querySelector(
    "#refresh-registration-requests",
);
const manageSharesButton = document.querySelector(
    "#manage-shares-button",
);
const shareDialog = document.querySelector("#share-dialog");
const shareForm = document.querySelector("#share-form");
const shareFileName = document.querySelector("#share-file-name");
const shareExpiry = document.querySelector("#share-expiry");
const shareDownloadLimit = document.querySelector(
    "#share-download-limit",
);
const shareError = document.querySelector("#share-error");
const createdShare = document.querySelector("#created-share");
const createdShareUrl = document.querySelector("#created-share-url");
const copyShareUrlButton = document.querySelector("#copy-share-url");
const cancelShareButton = document.querySelector("#cancel-share-button");
const createShareButton = document.querySelector("#create-share-button");
const sharesDialog = document.querySelector("#shares-dialog");
const closeSharesButton = document.querySelector("#close-shares-button");
const sharesMessage = document.querySelector("#shares-message");
const sharesList = document.querySelector("#shares-list");
let currentUser = null;

let currentPath = "";
let currentParentPath = null;

let vaultMode = "personal";
let selectedVaultUserId = null;
let selectedVaultOwner = null;
const maximumUploadSize = 100 * 1024 * 1024;

let selectedFile = null;

let entryBeingRenamed = null;
let entryBeingShared = null;
let unreadMessagesLoading = false;

function formatBytes(bytes) {
    if (bytes === 0) {
        return "0 B";
    }

    const units = ["B", "KB", "MB", "GB"];

    const unitIndex = Math.min(
        Math.floor(Math.log(bytes) / Math.log(1024)),
        units.length - 1,
    );

    const value = bytes / (1024 ** unitIndex);

    return `${value.toFixed(1)} ${units[unitIndex]}`;
}


function clearSelectedFile() {
    selectedFile = null;
    fileInput.value = "";
    uploadDetails.hidden = true;
}


function selectFile(file) {
    uploadMessage.hidden = true;
    uploadMessage.classList.remove("is-error");

    if (file.size > maximumUploadSize) {
        clearSelectedFile();

        uploadMessage.textContent =
            "The file exceeds the 100 MB limit.";
        uploadMessage.classList.add("is-error");
        uploadMessage.hidden = false;

        return;
    }

    selectedFile = file;
    selectedFileName.textContent = file.name;
    selectedFileSize.textContent = formatBytes(file.size);
    uploadDetails.hidden = false;
}

function getVaultApiBase() {
    if (vaultMode !== "admin") {
        return "/api";
    }

    if (selectedVaultUserId === null) {
        throw new Error(
            "No vault is selected.",
        );
    }

    const encodedUserId =
        encodeURIComponent(
            String(selectedVaultUserId),
        );

    return `/api/admin/vaults/${encodedUserId}`;
}

async function renameEntry(relativePath, newName) {
    const encodedPath =
        encodeRelativePath(relativePath);

    const response = await fetch(
        `${getVaultApiBase()}/entries/${encodedPath}`,
        {
            method: "PATCH",
            headers: {
                "Content-Type": "application/json",
            },
            body: JSON.stringify({
                name: newName,
            }),
        },
    );

    if (!response.ok) {
        let message =
            `Renaming failed: HTTP ${response.status}`;

        const data = await response
            .json()
            .catch(() => null);

        if (data?.error) {
            message = data.error;
        } else if (response.status === 409) {
            message =
                "A file or folder with this name already exists.";
        } else if (response.status === 404) {
            message =
                "The file or folder no longer exists.";
        }

        throw new Error(message);
    }

    return response.json();
}

async function createFolder(parentPath, folderName) {
    const response = await fetch(
    `${getVaultApiBase()}/folders`,
    {
        method: "POST",
        headers: {
            "Content-Type": "application/json",
        },
        body: JSON.stringify({
            path: parentPath,
            name: folderName,
        }),
    });

    const data = await response.json();

    if (!response.ok) {
        throw new Error(
            data.error ?? `HTTP ${response.status}`,
        );
    }

    return data;
}

function renderFolderNavigation(path, parentPath) {
    currentPath = path;
    currentParentPath = parentPath;

    folderToolbar.hidden = false;
    backFolderButton.disabled = parentPath === null;
    folderBreadcrumbs.replaceChildren();

    function addBreadcrumb(label, targetPath) {
        const button = document.createElement("button");

        button.type = "button";
        button.className = "breadcrumb-button";
        button.textContent = label;

        button.addEventListener("click", () => {
            loadFiles(targetPath).catch((error) => {
                filesMessage.textContent = error.message;
                filesMessage.classList.add("is-error");
                filesMessage.hidden = false;
            });
        });

        folderBreadcrumbs.append(button);
    }

    addBreadcrumb("Home", "");

    if (!path) {
        return;
    }

    let accumulatedPath = "";

    for (const part of path.split("/")) {
        const separator = document.createElement("span");

        separator.className = "breadcrumb-separator";
        separator.textContent = "/";

        folderBreadcrumbs.append(separator);

        accumulatedPath = accumulatedPath
            ? `${accumulatedPath}/${part}`
            : part;

        addBreadcrumb(part, accumulatedPath);
    }

    const currentButton =
        folderBreadcrumbs.lastElementChild;

    currentButton?.setAttribute(
        "aria-current",
        "page",
    );
}

async function loadAdminVaults() {
    const response = await fetch("/api/admin/vaults");

    if (!response.ok) {
        throw new Error(
            `The vault list could not be loaded: HTTP ${response.status}`,
        );
    }

    const data = await response.json();

    adminVaultSelect.replaceChildren();

    for (const vault of data.vaults) {
        const option = document.createElement("option");
        const entryLabel =
            vault.entry_count === 1 ? "item" : "items";

        option.value = String(vault.user.id);
        option.textContent =
            `${vault.user.username} · ` +
            `${vault.entry_count} ${entryLabel}`;

        adminVaultSelect.append(option);
    }

    if (data.vaults.length === 0) {
        selectedVaultUserId = null;
        selectedVaultOwner = null;
        return [];
    }

    const selectedVault =
        data.vaults.find(
            (vault) =>
                vault.user.id === selectedVaultUserId,
        ) ?? data.vaults[0];

    selectedVaultUserId = selectedVault.user.id;
    selectedVaultOwner = selectedVault.user;
    adminVaultSelect.value =
        String(selectedVaultUserId);

    return data.vaults;
}

async function loginUser(username, password) {
    const response = await fetch("/api/auth/login", {
        method: "POST",
        headers: {
            "Content-Type": "application/json",
        },
        body: JSON.stringify({
            username,
            password,
        }),
    });

    if (!response.ok) {
        if (response.status === 429) {
            throw new Error(
                "Too many attempts. Try again in 10 minutes.",
            );
        }

        if (response.status === 401) {
            throw new Error(
                "The username or password is incorrect.",
            );
        }

        throw new Error(
            `Sign-in failed: HTTP ${response.status}`,
        );
    }
    const data = await response.json();

    return data.user;
}


function renderUnreadMessages(count) {
    const normalizedCount = Math.max(0, Number(count) || 0);
    const hasUnread = normalizedCount > 0;
    const label = normalizedCount === 1
        ? "unread message"
        : "unread messages";

    messagesUnreadBadge.textContent = String(normalizedCount);
    messagesUnreadBadge.hidden = !hasUnread;
    messagesSummary.textContent = hasUnread
        ? `You have ${normalizedCount} ${label}.`
        : "You have no unread messages.";
    messagesService.classList.toggle("has-unread", hasUnread);
    document.title = hasUnread
        ? `(${normalizedCount}) CloudInBuzunar`
        : "CloudInBuzunar";
}


async function loadUnreadMessages({quiet = false} = {}) {
    if (currentUser === null || unreadMessagesLoading) {
        return;
    }

    unreadMessagesLoading = true;

    try {
        const response = await fetch("/api/messages/unread");

        if (response.status === 401) {
            showDisconnectedState();
            return;
        }

        if (!response.ok) {
            throw new Error(
                `Messages could not be checked: HTTP ${response.status}`,
            );
        }

        const data = await response.json();
        renderUnreadMessages(data.unread_count);
    } catch (error) {
        if (!quiet) {
            messagesSummary.textContent = error.message;
        }
    } finally {
        unreadMessagesLoading = false;
    }
}


async function registerUser(username, password) {
    const response = await fetch("/api/auth/register", {
        method: "POST",
        headers: {
            "Content-Type": "application/json",
        },
        body: JSON.stringify({
            username,
            password,
        }),
    });
    const data = await response.json().catch(() => null);

    if (!response.ok) {
        throw new Error(
            data?.error ??
            `The request could not be sent: HTTP ${response.status}`,
        );
    }

    return data;
}


function formatRegistrationDate(value) {
    const parsedDate = new Date(value);

    if (Number.isNaN(parsedDate.getTime())) {
        return "unknown date";
    }

    return parsedDate.toLocaleString("en-GB", {
        dateStyle: "short",
        timeStyle: "short",
    });
}


async function runRegistrationAction(
    registration,
    action,
) {
    const encodedId = encodeURIComponent(
        String(registration.id),
    );
    const isApproval = action === "approve";
    const endpoint = isApproval
        ? `/api/admin/registrations/${encodedId}/approve`
        : `/api/admin/registrations/${encodedId}`;
    const response = await fetch(endpoint, {
        method: isApproval ? "POST" : "DELETE",
    });
    const data = await response.json().catch(() => null);

    if (!response.ok) {
        throw new Error(
            data?.error ??
            `The action failed: HTTP ${response.status}`,
        );
    }

    await loadRegistrationRequests();

    if (isApproval && vaultMode === "admin") {
        await loadAdminVaults();
        await loadFiles("");
    }
}


function renderRegistrationRequests(registrations) {
    registrationRequestsList.replaceChildren();
    const requestLabel = registrations.length === 1
        ? "pending request"
        : "pending requests";

    registrationRequestsCount.textContent =
        `${registrations.length} ${requestLabel}`;
    accountApprovalsSummary.textContent = registrations.length === 0
        ? "There are no new requests."
        : `${registrations.length} ${requestLabel}.`;

    if (registrations.length === 0) {
        registrationRequestsMessage.textContent =
            "There are no new requests.";
        registrationRequestsMessage.hidden = false;
        return;
    }

    registrationRequestsMessage.hidden = true;

    for (const registration of registrations) {
        const item = document.createElement("li");
        const information = document.createElement("div");
        const username = document.createElement("strong");
        const createdAt = document.createElement("span");
        const actions = document.createElement("div");
        const approveButton = document.createElement("button");
        const rejectButton = document.createElement("button");

        item.className = "registration-request-row";
        information.className = "registration-request-information";
        actions.className = "registration-request-actions";
        username.textContent = registration.username;
        createdAt.textContent =
            `Requested: ${formatRegistrationDate(registration.created_at)}`;
        approveButton.type = "button";
        approveButton.textContent = "Approve";
        rejectButton.type = "button";
        rejectButton.className = "registration-reject-button";
        rejectButton.textContent = "Reject";

        for (const [button, action] of [
            [approveButton, "approve"],
            [rejectButton, "reject"],
        ]) {
            button.addEventListener("click", async () => {
                if (
                    action === "reject"
                    && !window.confirm(
                        `Reject the request from ${registration.username}?`,
                    )
                ) {
                    return;
                }

                approveButton.disabled = true;
                rejectButton.disabled = true;

                try {
                    await runRegistrationAction(
                        registration,
                        action,
                    );
                } catch (error) {
                    registrationRequestsMessage.textContent =
                        error.message;
                    registrationRequestsMessage.classList.add(
                        "is-error",
                    );
                    registrationRequestsMessage.hidden = false;
                    approveButton.disabled = false;
                    rejectButton.disabled = false;
                }
            });
        }

        information.append(username, createdAt);
        actions.append(approveButton, rejectButton);
        item.append(information, actions);
        registrationRequestsList.append(item);
    }
}


async function loadRegistrationRequests() {
    if (currentUser?.role !== "admin") {
        return;
    }

    registrationRequestsMessage.classList.remove("is-error");
    refreshRegistrationRequestsButton.disabled = true;

    try {
        const response = await fetch("/api/admin/registrations");
        const data = await response.json().catch(() => null);

        if (!response.ok) {
            throw new Error(
                data?.error ??
                `The requests could not be loaded: HTTP ${response.status}`,
            );
        }

        renderRegistrationRequests(data.registrations);
    } catch (error) {
        registrationRequestsMessage.textContent = error.message;
        registrationRequestsMessage.classList.add("is-error");
        registrationRequestsMessage.hidden = false;
    } finally {
        refreshRegistrationRequestsButton.disabled = false;
    }
}


async function logoutUser() {
    const response = await fetch("/api/auth/logout", {
        method: "POST",
    });

    if (!response.ok) {
        throw new Error("Logout failed");
    }
}


async function restoreSession() {
    const response = await fetch("/api/auth/me");

    if (response.status === 401) {
        return null;
    }

    if (!response.ok) {
        throw new Error("Session check failed");
    }

    const data = await response.json();

    return data.user;
}

function uploadFile(file, path) {
    return new Promise((resolve, reject) => {
        const formData = new FormData();
        const request = new XMLHttpRequest();

        formData.append("file", file);
        formData.append("path", path);
        request.open(
    "POST",
    `${getVaultApiBase()}/files`,
);

        request.upload.addEventListener("progress", (event) => {
            if (!event.lengthComputable) {
                return;
            }

            const percent = Math.round(
                (event.loaded / event.total) * 100,
            );

            uploadProgress.value = percent;
            uploadPercent.textContent = `${percent}%`;
        });

        request.addEventListener("load", () => {
            if (request.status === 201) {
                resolve(JSON.parse(request.responseText));
                return;
            }

            let message = `Upload failed: HTTP ${request.status}`;

            if (request.status === 409) {
                message = "A file with this name already exists.";
            } else if (request.status === 401) {
                message = "The session is no longer authorized.";
            } else if (request.status === 413) {
                message = "The file exceeds the server limit.";
            }

            reject(new Error(message));
        });

        request.addEventListener("error", () => {
            reject(new Error("The connection to the server failed."));
        });

        request.send(formData);
    });
}

function encodeRelativePath(path) {
    return path
        .split("/")
        .map((part) => encodeURIComponent(part))
        .join("/");
}

async function openFile(relativePath) {
    const previewWindow = window.open("about:blank", "_blank");

    if (!previewWindow) {
        throw new Error(
            "The browser blocked opening a new tab.",
        );
    }

    try {
        const encodedPath = encodeRelativePath(relativePath);

        const response = await fetch(
    `${getVaultApiBase()}/files/${encodedPath}`,
);

        if (!response.ok) {
            throw new Error(
                `The file could not be opened: HTTP ${response.status}`,
            );
        }

        const fileBlob = await response.blob();
        const fileUrl = URL.createObjectURL(fileBlob);

        previewWindow.location.href = fileUrl;

        setTimeout(() => {
            URL.revokeObjectURL(fileUrl);
        }, 60_000);
    } catch (error) {
        previewWindow.close();
        throw error;
    }
}

async function downloadFile(relativePath, filename) {
    const encodedPath =
        encodeRelativePath(relativePath);

    const response = await fetch(
        `${getVaultApiBase()}/files/${encodedPath}`,
    );

    if (!response.ok) {
        throw new Error(
            `The file could not be downloaded: HTTP ${response.status}`,
        );
    }

    const fileBlob = await response.blob();
    const fileUrl = URL.createObjectURL(fileBlob);
    const downloadLink =
        document.createElement("a");

    downloadLink.href = fileUrl;
    downloadLink.download = filename;
    downloadLink.hidden = true;

    document.body.append(downloadLink);
    downloadLink.click();
    downloadLink.remove();

    setTimeout(() => {
        URL.revokeObjectURL(fileUrl);
    }, 60_000);
}

async function deleteFile(relativePath) {
    const encodedPath = encodeRelativePath(relativePath);

    const response = await fetch(
    `${getVaultApiBase()}/files/${encodedPath}`,
    {
        method: "DELETE",
    },
);

    if (!response.ok) {
        throw new Error(
            `The file could not be deleted: HTTP ${response.status}`,
        );
    }

    return response.json();
}

async function deleteFolder(relativePath) {
    const encodedPath =
        encodeRelativePath(relativePath);

    const response = await fetch(
        `${getVaultApiBase()}/folders/${encodedPath}`,
        {
            method: "DELETE",
        },
    );

    if (!response.ok) {
        let message =
            `The folder could not be deleted: HTTP ${response.status}`;

        if (response.status === 404) {
            message = "The folder no longer exists.";
        } else if (response.status === 400) {
            message =
                "The folder cannot be deleted from this location.";
        }

        throw new Error(message);
    }

    return response.json();
}

function getVisibleVaultOwnerId() {
    if (vaultMode === "admin") {
        return selectedVaultUserId;
    }

    return currentUser?.id ?? null;
}

async function createTemporaryShare(entry, expiryHours, maxDownloads) {
    const payload = {
        path: entry.path,
        expiry_hours: expiryHours,
        max_downloads: maxDownloads,
    };
    const ownerUserId = getVisibleVaultOwnerId();

    if (vaultMode === "admin") {
        payload.owner_user_id = ownerUserId;
    }

    const response = await fetch("/api/shares", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify(payload),
    });
    const data = await response.json().catch(() => null);

    if (!response.ok) {
        throw new Error(
            data?.error ??
            `The link could not be created: HTTP ${response.status}`,
        );
    }

    return data;
}

function formatShareDate(value) {
    const date = new Date(value);

    if (Number.isNaN(date.getTime())) {
        return "unknown date";
    }

    return date.toLocaleString("en-GB", {
        dateStyle: "short",
        timeStyle: "short",
    });
}

function renderShares(shares) {
    sharesList.replaceChildren();

    if (shares.length === 0) {
        sharesMessage.textContent = "There are no links for this vault.";
        return;
    }

    sharesMessage.textContent = `${shares.length} links created.`;

    for (const share of shares) {
        const row = document.createElement("li");
        const information = document.createElement("div");
        const name = document.createElement("strong");
        const details = document.createElement("span");
        const state = document.createElement("span");
        const actions = document.createElement("div");
        const revokeButton = document.createElement("button");
        const limit = share.max_downloads === null
            ? "unlimited"
            : `${share.download_count}/${share.max_downloads}`;
        const inactive = share.revoked || share.expired || share.exhausted;

        row.className = "share-row";
        information.className = "share-information";
        details.className = "share-details";
        state.className = "share-state";
        actions.className = "share-actions";
        name.textContent = share.file_name;
        details.textContent =
            `Expires: ${formatShareDate(share.expires_at)} · ` +
            `downloads: ${limit}`;
        state.textContent = share.revoked
            ? "Revoked"
            : share.expired
                ? "Expired"
                : share.exhausted
                    ? "Limit reached"
                    : "Active";
        revokeButton.type = "button";
        revokeButton.className = "share-revoke-button";
        revokeButton.textContent = inactive ? "Unavailable" : "Revoke";
        revokeButton.disabled = inactive;

        revokeButton.addEventListener("click", async () => {
            if (!window.confirm(`Revoke the link for “${share.file_name}”?`)) {
                return;
            }

            revokeButton.disabled = true;

            try {
                const response = await fetch(`/api/shares/${share.id}`, {
                    method: "DELETE",
                });

                if (!response.ok) {
                    throw new Error(`Revoking failed: HTTP ${response.status}`);
                }

                await loadShares();
            } catch (error) {
                sharesMessage.textContent = error.message;
                revokeButton.disabled = false;
            }
        });

        information.append(name, details, state);
        actions.append(revokeButton);
        row.append(information, actions);
        sharesList.append(row);
    }
}

async function loadShares() {
    const ownerUserId = getVisibleVaultOwnerId();
    const query = new URLSearchParams();

    if (ownerUserId !== null) {
        query.set("owner_user_id", String(ownerUserId));
    }

    const response = await fetch(`/api/shares?${query.toString()}`);
    const data = await response.json().catch(() => null);

    if (!response.ok) {
        throw new Error(
            data?.error ??
            `The links could not be loaded: HTTP ${response.status}`,
        );
    }

    renderShares(data.shares);
}

function renderFiles(entries) {
    fileList.replaceChildren();

    if (entries.length === 0) {
        filesMessage.textContent =
            "The folder is empty.";
        filesMessage.classList.remove("is-error");
        filesMessage.hidden = false;
        return;
    }

    filesMessage.hidden = true;

    for (const entry of entries) {
        const item = document.createElement("li");
        const information = document.createElement("div");
        const actions = document.createElement("div");
        const name = document.createElement("span");
        const details = document.createElement("span");
        const openButton = document.createElement("button");

        item.className = "file-row";
        item.dataset.path = entry.path;
        information.className = "file-information";
        actions.className = "file-actions";
        name.className = "file-name";
        details.className = "file-details";
        openButton.className = "file-open-button";

        if (entry.type === "folder") {
            name.textContent = `📁 ${entry.name}`;
            details.textContent = "Folder";
            openButton.textContent = "Open";
        } else {
            name.textContent = `📄 ${entry.name}`;
            details.textContent =
                formatBytes(entry.size_bytes);
            openButton.textContent = "Open";
        }

        openButton.type = "button";

        openButton.addEventListener(
            "click",
            async () => {
                openButton.disabled = true;
                openButton.textContent =
                    entry.type === "folder"
                        ? "Opening..."
                        : "Loading...";

                try {
                    if (entry.type === "folder") {
                        await loadFiles(entry.path);
                    } else {
                        await openFile(entry.path);
                    }
                } catch (error) {
                    filesMessage.textContent =
                        error.message;
                    filesMessage.classList.add(
                        "is-error",
                    );
                    filesMessage.hidden = false;
                } finally {
                    openButton.disabled = false;
                    openButton.textContent = "Open";
                }
            },
        );

        information.append(name, details);
        actions.append(openButton);

if (entry.type === "file") {
    const downloadButton =
        document.createElement("button");

    downloadButton.className =
        "file-open-button download-button";
    downloadButton.textContent = "Download";
    downloadButton.type = "button";

    downloadButton.addEventListener(
        "click",
        async () => {
            downloadButton.disabled = true;
            downloadButton.textContent =
                "Downloading...";

            try {
                await downloadFile(
                    entry.path,
                    entry.name,
                );
            } catch (error) {
                filesMessage.textContent =
                    error.message;
                filesMessage.classList.add(
                    "is-error",
                );
                filesMessage.hidden = false;
            } finally {
                downloadButton.disabled = false;
                downloadButton.textContent =
                    "Download";
            }
        },
    );

    actions.append(downloadButton);

    const shareButton = document.createElement("button");

    shareButton.className = "file-open-button share-button";
    shareButton.textContent = "Share";
    shareButton.type = "button";
    shareButton.addEventListener("click", () => {
        entryBeingShared = entry;
        shareFileName.textContent = entry.name;
        shareForm.reset();
        shareExpiry.value = "24";
        shareError.hidden = true;
        createdShare.hidden = true;
        createShareButton.hidden = false;
        shareDialog.showModal();
    });

    actions.append(shareButton);
}

const renameButton =
    document.createElement("button");

renameButton.className =
    "file-open-button rename-button";
renameButton.textContent = "Rename";
renameButton.type = "button";

renameButton.addEventListener(
    "click",
    () => {
        entryBeingRenamed = entry;

        renameCurrentName.textContent =
            `Current name: ${entry.name}`;

        renameNameInput.value = entry.name;

        renameError.textContent = "";
        renameError.hidden = true;

        renameDialog.showModal();
        renameNameInput.focus();
        renameNameInput.select();
    },
);

actions.append(renameButton);

        const deleteButton =
    document.createElement("button");

deleteButton.className = "delete-button";
deleteButton.textContent = "Delete";
deleteButton.type = "button";

deleteButton.addEventListener(
    "click",
    async () => {
        const confirmationMessage =
            entry.type === "folder"
                ? (
                    `Delete the folder “${entry.name}” ` +
                    "and ALL of its contents? " +
                    "This action cannot be undone."
                )
                : (
                    `Permanently delete the file ` +
                    `“${entry.name}”?`
                );

        const confirmed =
            window.confirm(confirmationMessage);

        if (!confirmed) {
            return;
        }

        deleteButton.disabled = true;
        deleteButton.textContent = "Deleting...";

        try {
            if (entry.type === "folder") {
                await deleteFolder(entry.path);
            } else {
                await deleteFile(entry.path);
            }

            await loadFiles(currentPath);

            filesMessage.textContent =
                entry.type === "folder"
                    ? `Folder ${entry.name} was deleted.`
                    : `${entry.name} was deleted.`;

            filesMessage.classList.remove(
                "is-error",
            );
            filesMessage.hidden = false;
        } catch (error) {
            filesMessage.textContent =
                error.message;
            filesMessage.classList.add(
                "is-error",
            );
            filesMessage.hidden = false;

            deleteButton.disabled = false;
            deleteButton.textContent = "Delete";
        }
    },
);

actions.append(deleteButton);


        item.append(information, actions);
        fileList.append(item);
    }
}


function showDisconnectedState() {
    currentUser = null;
    systemStatusService.hidden = true;
    mirrorService.hidden = true;
    dayService.hidden = true;
    roomService.hidden = true;
    robotService.hidden = true;
    webWatchersService.hidden = true;
    messagesService.hidden = true;
    renderUnreadMessages(0);
    accountApprovalsService.hidden = true;
    registrationRequestsSection.hidden = true;
    registrationRequestsList.replaceChildren();
    currentPath = "";
    currentParentPath = null;

    vaultMode = "personal";
    selectedVaultUserId = null;
    selectedVaultOwner = null;

    vaultModeSwitch.hidden = true;
    adminVaultControls.hidden = true;
    adminVaultSelect.replaceChildren();

    personalVaultButton.classList.add("is-active");
    adminVaultButton.classList.remove("is-active");

    folderToolbar.hidden = true;
    manageSharesButton.hidden = true;
    folderBreadcrumbs.replaceChildren();
    newFolderButton.hidden = false;

    connectionStatus.textContent = "Not signed in";
    loginButton.textContent = "Sign in";

    filesMessage.textContent =
        "Sign in to see your files.";
    filesMessage.hidden = false;

    fileList.replaceChildren();
    uploadForm.hidden = true;
    clearSelectedFile();

    uploadMessage.textContent = "";
    uploadMessage.classList.remove("is-error");
    uploadMessage.hidden = true;
}


function showConnectedState(fileCount) {
    const label =
        fileCount === 1 ? "item" : "items";

    systemStatusService.hidden = currentUser.role !== "admin";
    mirrorService.hidden = currentUser.role !== "admin";
    dayService.hidden = currentUser.role !== "admin";
    roomService.hidden = currentUser.role !== "admin";
    robotService.hidden = currentUser.role !== "admin";
    webWatchersService.hidden = currentUser.role !== "admin";
    messagesService.hidden = false;
    accountApprovalsService.hidden = currentUser.role !== "admin";
    registrationRequestsSection.hidden = currentUser.role !== "admin";

    vaultModeSwitch.hidden =
        currentUser.role !== "admin";
    manageSharesButton.hidden = false;

    if (vaultMode === "admin") {
        const ownerName =
            selectedVaultOwner?.username ??
            "unknown user";

        connectionStatus.textContent =
            `Managing the vault of ${ownerName} · ` +
            `${fileCount} ${label}`;

        uploadForm.hidden = false;
        newFolderButton.hidden = false;
        adminVaultControls.hidden = false;
    } else {
        const roleLabel =
            currentUser.role === "admin"
                ? "administrator"
                : "user";

        connectionStatus.textContent =
            `${currentUser.username} · ${roleLabel} · ` +
            `${fileCount} ${label}`;

        uploadForm.hidden = false;
        newFolderButton.hidden = false;
        adminVaultControls.hidden = true;
    }

    loginButton.textContent = "Sign out";
}

async function loadFiles(path = currentPath) {
    const query = new URLSearchParams({
        path,
    });

    let endpoint = `/api/files?${query.toString()}`;

    if (vaultMode === "admin") {
        if (selectedVaultUserId === null) {
            throw new Error(
                "No vault is selected.",
            );
        }

        const encodedUserId =
            encodeURIComponent(
                String(selectedVaultUserId),
            );

        endpoint =
            `/api/admin/vaults/${encodedUserId}/files` +
            `?${query.toString()}`;
    }

    const response = await fetch(endpoint);

    if (!response.ok) {
        throw new Error(
            `API returned ${response.status}`,
        );
    }

    const data = await response.json();

    if (vaultMode === "admin") {
        selectedVaultOwner = data.owner;
    }

    renderFolderNavigation(
        data.path,
        data.parent_path,
    );

    renderFiles(data.entries);
    showConnectedState(data.count);
}


function showVaultError(error) {
    filesMessage.textContent = error.message;
    filesMessage.classList.add("is-error");
    filesMessage.hidden = false;
}


function choosePersonalVault() {
    vaultMode = "personal";
    selectedVaultUserId = null;
    selectedVaultOwner = null;
    currentPath = "";
    currentParentPath = null;

    personalVaultButton.classList.add("is-active");
    adminVaultButton.classList.remove("is-active");
    adminVaultControls.hidden = true;
}


personalVaultButton.addEventListener(
    "click",
    async () => {
        choosePersonalVault();

        try {
            await loadFiles("");
        } catch (error) {
            showVaultError(error);
        }
    },
);


adminVaultButton.addEventListener(
    "click",
    async () => {
        if (
            currentUser === null ||
            currentUser.role !== "admin"
        ) {
            return;
        }

        vaultMode = "admin";
        currentPath = "";
        currentParentPath = null;

        personalVaultButton.classList.remove(
            "is-active",
        );
        adminVaultButton.classList.add(
            "is-active",
        );
        adminVaultControls.hidden = false;

        try {
            const vaults = await loadAdminVaults();

            if (vaults.length === 0) {
                fileList.replaceChildren();
                folderToolbar.hidden = true;
                uploadForm.hidden = true;

                filesMessage.textContent =
                    "There are no vaults.";
                filesMessage.hidden = false;
                return;
            }

            await loadFiles("");
        } catch (error) {
            showVaultError(error);
        }
    },
);


adminVaultSelect.addEventListener(
    "change",
    async () => {
        const userId = Number.parseInt(
            adminVaultSelect.value,
            10,
        );

        if (!Number.isInteger(userId)) {
            return;
        }

        selectedVaultUserId = userId;
        selectedVaultOwner = null;
        currentPath = "";
        currentParentPath = null;

        try {
            await loadFiles("");
        } catch (error) {
            showVaultError(error);
        }
    },
);


loginButton.addEventListener("click", async () => {
    if (currentUser) {
        try {
            await logoutUser();
            showDisconnectedState();
        } catch (error) {
            connectionStatus.textContent =
                "Signing out failed.";
        }

        return;
    }

    loginError.hidden = true;
    loginDialog.showModal();
    usernameInput.focus();
});


closeLoginButton.addEventListener("click", () => {
    loginDialog.close();
    loginForm.reset();
    loginError.hidden = true;
});


openRegistrationButton.addEventListener("click", () => {
    loginDialog.close();
    loginForm.reset();
    loginError.hidden = true;
    registrationForm.reset();
    registrationMessage.hidden = true;
    registrationMessage.classList.remove("is-success");
    registrationDialog.showModal();
    registrationUsernameInput.focus();
});


closeRegistrationButton.addEventListener("click", () => {
    registrationDialog.close();
    registrationForm.reset();
    registrationMessage.hidden = true;
    registrationMessage.classList.remove("is-success");
    loginDialog.showModal();
    usernameInput.focus();
});


registrationForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    registrationMessage.hidden = true;
    registrationMessage.classList.remove("is-success");

    if (
        registrationPasswordInput.value
        !== registrationPasswordConfirmation.value
    ) {
        registrationMessage.textContent = "The passwords do not match.";
        registrationMessage.hidden = false;
        return;
    }

    submitRegistrationButton.disabled = true;

    try {
        const data = await registerUser(
            registrationUsernameInput.value.trim(),
            registrationPasswordInput.value,
        );

        registrationForm.reset();
        registrationMessage.textContent = data.message;
        registrationMessage.classList.add("is-success");
        registrationMessage.hidden = false;
    } catch (error) {
        registrationMessage.textContent = error.message;
        registrationMessage.hidden = false;
    } finally {
        submitRegistrationButton.disabled = false;
    }
});


refreshRegistrationRequestsButton.addEventListener(
    "click",
    loadRegistrationRequests,
);


loginForm.addEventListener("submit", async (event) => {
    event.preventDefault();

    const username = usernameInput.value.trim();
    const password = passwordInput.value;

    loginError.hidden = true;

    try {
        currentUser = await loginUser(username, password);
        await loadFiles();
        await loadUnreadMessages();

        if (currentUser.role === "admin") {
            await loadRegistrationRequests();
        }

        loginDialog.close();
        loginForm.reset();
    } catch (error) {
        currentUser = null;
        loginError.textContent = error.message;
        loginError.hidden = false;
    }
});


backFolderButton.addEventListener(
    "click",
    async () => {
        if (currentParentPath === null) {
            return;
        }

        backFolderButton.disabled = true;

        try {
            await loadFiles(currentParentPath);
        } catch (error) {
            filesMessage.textContent = error.message;
            filesMessage.classList.add("is-error");
            filesMessage.hidden = false;

            backFolderButton.disabled = false;
        }
    },
);


newFolderButton.addEventListener("click", () => {
    folderForm.reset();
    folderError.hidden = true;
    folderDialog.showModal();
    folderNameInput.focus();
});

cancelFolderButton.addEventListener(
    "click",
    () => {
        folderDialog.close();
        folderForm.reset();
        folderError.hidden = true;
    },
);

folderForm.addEventListener(
    "submit",
    async (event) => {
        event.preventDefault();

        const folderName =
            folderNameInput.value.trim();
        const submitButton =
            folderForm.querySelector(
                'button[type="submit"]',
            );

        folderError.hidden = true;
        submitButton.disabled = true;

        try {
            const createdFolder =
                await createFolder(
                    currentPath,
                    folderName,
                );

            folderDialog.close();
            folderForm.reset();

            await loadFiles(currentPath);

            filesMessage.textContent =
                `Folder “${createdFolder.name}” was created.`;
            filesMessage.classList.remove(
                "is-error",
            );
            filesMessage.hidden = false;
        } catch (error) {
            folderError.textContent =
                error.message;
            folderError.hidden = false;
        } finally {
            submitButton.disabled = false;
        }
    },
);


cancelRenameButton.addEventListener(
    "click",
    () => {
        renameDialog.close();
    },
);


renameDialog.addEventListener(
    "close",
    () => {
        renameForm.reset();
        renameCurrentName.textContent = "";
        renameError.textContent = "";
        renameError.hidden = true;
        entryBeingRenamed = null;
    },
);


renameForm.addEventListener(
    "submit",
    async (event) => {
        event.preventDefault();

        if (entryBeingRenamed === null) {
            return;
        }

        const newName =
            renameNameInput.value.trim();

        if (!newName) {
            renameError.textContent =
                "The name cannot be empty.";
            renameError.hidden = false;
            return;
        }

        const entryToRename =
            entryBeingRenamed;

        const submitButton =
            renameForm.querySelector(
                'button[type="submit"]',
            );

        renameError.hidden = true;
        submitButton.disabled = true;
        submitButton.textContent =
            "Saving...";

        let renamedEntry;

        try {
            renamedEntry = await renameEntry(
                entryToRename.path,
                newName,
            );
        } catch (error) {
            renameError.textContent =
                error.message;
            renameError.hidden = false;
            return;
        } finally {
            submitButton.disabled = false;
            submitButton.textContent =
                "Save name";
        }

        renameDialog.close();

        try {
            await loadFiles(currentPath);

            filesMessage.textContent =
                `${entryToRename.name} was ` +
                `renamed to ${renamedEntry.name}.`;

            filesMessage.classList.remove(
                "is-error",
            );
            filesMessage.hidden = false;
        } catch (error) {
            showVaultError(error);
        }
    },
);

shareForm.addEventListener("submit", async (event) => {
    event.preventDefault();

    if (entryBeingShared === null) {
        return;
    }

    const limitValue = shareDownloadLimit.value.trim();
    const maxDownloads = limitValue === ""
        ? null
        : Number.parseInt(limitValue, 10);

    shareError.hidden = true;
    createShareButton.disabled = true;
    createShareButton.textContent = "Creating...";

    try {
        const result = await createTemporaryShare(
            entryBeingShared,
            Number.parseInt(shareExpiry.value, 10),
            maxDownloads,
        );
        createdShareUrl.value = new URL(result.url, window.location.origin).href;
        createdShare.hidden = false;
        createShareButton.hidden = true;
        createdShareUrl.select();
    } catch (error) {
        shareError.textContent = error.message;
        shareError.hidden = false;
    } finally {
        createShareButton.disabled = false;
        createShareButton.textContent = "Create link";
    }
});

cancelShareButton.addEventListener("click", () => {
    shareDialog.close();
});

shareDialog.addEventListener("close", () => {
    shareForm.reset();
    entryBeingShared = null;
    createdShare.hidden = true;
    createdShareUrl.value = "";
    createShareButton.hidden = false;
    shareError.hidden = true;
});

copyShareUrlButton.addEventListener("click", async () => {
    try {
        await navigator.clipboard.writeText(createdShareUrl.value);
        copyShareUrlButton.textContent = "Copied";
    } catch (error) {
        createdShareUrl.select();
        copyShareUrlButton.textContent = "Selected";
    }

    window.setTimeout(() => {
        copyShareUrlButton.textContent = "Copy";
    }, 1800);
});

manageSharesButton.addEventListener("click", async () => {
    sharesList.replaceChildren();
    sharesMessage.textContent = "Loading...";
    sharesDialog.showModal();

    try {
        await loadShares();
    } catch (error) {
        sharesMessage.textContent = error.message;
    }
});

closeSharesButton.addEventListener("click", () => {
    sharesDialog.close();
});

fileInput.addEventListener("change", () => {
    const file = fileInput.files[0];

    if (file) {
        selectFile(file);
    }
});


clearFileButton.addEventListener("click", () => {
    clearSelectedFile();
    uploadMessage.hidden = true;
});


for (const eventName of ["dragenter", "dragover"]) {
    dropZone.addEventListener(eventName, (event) => {
        event.preventDefault();
        dropZone.classList.add("is-dragging");
    });
}


for (const eventName of ["dragleave", "drop"]) {
    dropZone.addEventListener(eventName, (event) => {
        event.preventDefault();
        dropZone.classList.remove("is-dragging");
    });
}


dropZone.addEventListener("drop", (event) => {
    const file = event.dataTransfer.files[0];

    if (file) {
        selectFile(file);
    }
});


uploadForm.addEventListener("submit", async (event) => {
    event.preventDefault();

    if (!selectedFile || !currentUser) {
        return;
    }

    uploadButton.disabled = true;
    uploadProgress.value = 0;
    uploadPercent.textContent = "0%";
    uploadProgressWrapper.hidden = false;
    uploadMessage.hidden = true;
    uploadMessage.classList.remove("is-error");

    try {
        const uploadedFile =
            await uploadFile(
                selectedFile,
                currentPath,
);

        uploadMessage.textContent =
            `${uploadedFile.name} was uploaded.`;
        uploadMessage.hidden = false;

        clearSelectedFile();
        await loadFiles();
    } catch (error) {
        uploadMessage.textContent = error.message;
        uploadMessage.classList.add("is-error");
        uploadMessage.hidden = false;
    } finally {
        uploadButton.disabled = false;
        uploadProgressWrapper.hidden = true;
    }
});

// "/#file=Folder%2Fname.pdf", from a search result: opens the folder and points at the file.
async function openLinkedFile() {
    const target = location.hash.match(/^#file=(.+)$/)?.[1];

    if (!target || currentUser === null) {
        return;
    }

    try {
        const path = decodeURIComponent(target);
        const folder = path.includes("/")
            ? path.slice(0, path.lastIndexOf("/"))
            : "";

        if (vaultMode === "admin") {
            choosePersonalVault();
        }

        await loadFiles(folder);
        const row = [...fileList.children].find(
            (item) => item.dataset.path === path,
        );

        if (!row) {
            throw new Error("This file is no longer here.");
        }

        row.scrollIntoView({block: "center"});
        row.classList.remove("is-found");
        void row.offsetWidth;
        row.classList.add("is-found");
    } catch (error) {
        showVaultError(error);
    }
}


window.addEventListener("hashchange", openLinkedFile);


async function initializeApplication() {
    try {
        const user = await restoreSession();

        if (user === null) {
            showDisconnectedState();
            return;
        }

        currentUser = user;
        await loadFiles();
        await openLinkedFile();
        await loadUnreadMessages();

        if (currentUser.role === "admin") {
            await loadRegistrationRequests();
        }
    } catch (error) {
        showDisconnectedState();
    }
}


initializeApplication();

window.setInterval(() => {
    if (currentUser !== null && !document.hidden) {
        loadUnreadMessages({quiet: true});
    }
}, 5000);
