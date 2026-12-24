const monitorStatus = document.querySelector("#monitor-status");
const connectionStatus = document.querySelector(
    "#monitor-connection-status",
);
const refreshButton = document.querySelector(
    "#refresh-monitor-button",
);
const startRemoteButton = document.querySelector(
    "#start-remote-button",
);
const connectButton = document.querySelector(
    "#connect-monitor-button",
);
const stopSourceButton = document.querySelector(
    "#stop-source-button",
);
const startSpeakerButton = document.querySelector("#start-speaker-button");
const speakerMicButton = document.querySelector("#speaker-mic-button");
const speakerFileButton = document.querySelector("#speaker-file-button");
const speakerFileInput = document.querySelector("#speaker-file-input");
const remoteVideo = document.querySelector("#remote-video");
const placeholder = document.querySelector(
    "#monitor-placeholder",
);
const liveBadge = document.querySelector(
    "#monitor-live-badge",
);
const monitorError = document.querySelector("#monitor-error");
const createPairingCodeButton = document.querySelector(
    "#create-pairing-code-button",
);
const pairingCode = document.querySelector("#pairing-code");
const pairingCodeStatus = document.querySelector(
    "#pairing-code-status",
);
const cameraFacingSelect = document.querySelector(
    "#monitor-camera-facing",
);
const recordingStatus = document.querySelector("#recording-status");
const recordingModeSelect = document.querySelector("#recording-mode");
const recordingRetentionSelect = document.querySelector(
    "#recording-retention",
);
const recordingCameraFacingSelect = document.querySelector(
    "#recording-camera-facing",
);
const applyRecordingButton = document.querySelector(
    "#apply-recording-button",
);
const recordingCount = document.querySelector("#recording-count");
const recordingStorage = document.querySelector("#recording-storage");
const recordingList = document.querySelector("#recording-list");
const voiceFilter = document.querySelector("#voice-filter");
const voiceFilterLabel = document.querySelector("#voice-filter-label");
const voiceFilterCount = document.querySelector("#voice-filter-count");

let availableSession = null;
let sourceIsArmed = false;
let peerConnection = null;
let connectedSessionId = null;
let refreshTimer = null;
let viewerHeartbeatTimer = null;
let connectWhenReady = false;
let speakerSender = null;
let outgoingAudio = null;
let cameraSelectionInitialized = false;
let recordingSelectionInitialized = false;
let recordingsTimer = null;
let recordingArchiveMode = "off";
let browserMediaRecorder = null;
let browserRecordingChunks = [];
let browserRecordingStartedAt = null;
let browserRecordingMode = "off";
let browserRecordingTimer = null;
let browserRecordingStopPromise = null;
let renderedRecordingsKey = null;
let latestRecordings = [];
// Recordings whose full list of voices was opened.
const openVoices = new Set();
const recordingObjectUrls = new Set();

const browserRecordingSegmentMilliseconds = 10 * 60 * 1000;
const browserRecordingVideoBitrate = 900_000;


async function readJsonResponse(response) {
    let data = null;

    try {
        data = await response.json();
    } catch (error) {
        data = null;
    }

    if (!response.ok) {
        throw new Error(
            data?.error
            ?? `The request failed: HTTP ${response.status}`,
        );
    }

    return data;
}


function showError(message) {
    monitorError.textContent = message;
    monitorError.hidden = false;
}


function clearError() {
    monitorError.textContent = "";
    monitorError.hidden = true;
}


function formatBytes(bytes) {
    if (!bytes) {
        return "0 B";
    }

    const units = ["B", "KB", "MB", "GB"];
    const index = Math.min(
        Math.floor(Math.log(bytes) / Math.log(1024)),
        units.length - 1,
    );
    return `${(bytes / (1024 ** index)).toFixed(1)} ${units[index]}`;
}


function recordingModeLabel(mode) {
    if (mode === "audio") {
        return "Only sound is recorded";
    }

    if (mode === "video") {
        return "Video and sound are recorded at 480p";
    }

    return "Recording is off";
}


function formatRecordingOffset(seconds) {
    const safeSeconds = Math.max(0, Math.floor(Number(seconds) || 0));
    const minutes = Math.floor(safeSeconds / 60);
    const remainingSeconds = safeSeconds % 60;
    return `${String(minutes).padStart(2, "0")}:`
        + String(remainingSeconds).padStart(2, "0");
}


function appendReanalyzeButton(activity, entry) {
    if (["pending", "processing"].includes(entry.speech_status)) {
        return;
    }

    const button = document.createElement("button");
    button.type = "button";
    button.className = "monitor-speech-reanalyze";
    button.textContent = "Analyze again";
    button.title = "Repeat the detection with the current settings";
    button.addEventListener("click", async () => {
        button.disabled = true;
        button.textContent = "Starting...";

        try {
            const response = await fetch(
                `/api/monitor/recordings/${entry.id}/speech/reanalyze`,
                {method: "POST"},
            );
            await readJsonResponse(response);
            await loadRecordings();
        } catch (error) {
            showError(error.message);
            button.disabled = false;
            button.textContent = "Analyze again";
        }
    });
    activity.append(button);
}


// Each voice with the time it was heard and, once written, what was said.
function createVoices(entry, player) {
    const box = document.createElement("div");
    box.className = "monitor-voices";
    const heading = document.createElement("div");
    heading.className = "monitor-voices-heading";
    const seconds = entry.voices.reduce((sum, voice) => sum + voice.end - voice.start, 0);
    const title = document.createElement("strong");
    title.textContent = `Voices: ${entry.voices.length}`;
    const state = document.createElement("span");
    state.textContent = {
        pending: "text waiting for its turn",
        processing: "writing the text...",
        failed: "the text could not be written",
    }[entry.transcript_status] ?? (
        entry.voices.some((voice) => voice.text)
            ? `${Math.round(seconds)} s of speech`
            : `${Math.round(seconds)} s of speech, too distant or noisy to write down`
    );
    heading.append(title, state);
    appendReanalyzeButton(heading, entry);
    box.append(heading);

    const list = document.createElement("ol");
    const opened = openVoices.has(entry.id);
    const visible = opened ? entry.voices : entry.voices.slice(0, 5);

    for (const voice of visible) {
        const line = document.createElement("li");
        const jump = document.createElement("button");
        jump.type = "button";
        jump.className = "monitor-speech-time";
        jump.textContent = new Date(
            new Date(entry.started_at).getTime() + voice.start * 1000,
        ).toLocaleTimeString("en-GB");
        jump.title = `Play from ${formatRecordingOffset(Math.floor(voice.start))}`;
        jump.addEventListener("click", () => {
            player.currentTime = Math.max(0, voice.start - 1);
            player.play().catch(() => {});
        });
        const text = document.createElement("span");

        if (voice.text) {
            text.textContent = voice.text;
        } else {
            text.className = "is-quiet";
            text.textContent = voice.unclear
                ? `${Math.max(1, Math.round(voice.end - voice.start))} s, could not be understood`
                : `${Math.max(1, Math.round(voice.end - voice.start))} s`;
        }

        line.append(jump, text);
        list.append(line);
    }

    box.append(list);

    if (entry.voices.length > 5) {
        const more = document.createElement("button");
        more.type = "button";
        more.className = "monitor-speech-reanalyze";
        more.textContent = opened
            ? "Show less"
            : `Show all ${entry.voices.length}`;
        more.addEventListener("click", () => {
            if (opened) {
                openVoices.delete(entry.id);
            } else {
                openVoices.add(entry.id);
            }
            box.replaceWith(createVoices(entry, player));
        });
        box.append(more);
    }

    return box;
}


function createSpeechActivity(entry, player) {
    if (entry.speech_status === "complete" && entry.voices?.length > 0) {
        return createVoices(entry, player);
    }

    const activity = document.createElement("div");
    activity.className = "monitor-speech-activity";

    if (["pending", "processing"].includes(entry.speech_status)) {
        activity.textContent = "Listening for voices...";
        return activity;
    }

    if (entry.speech_status === "unavailable") {
        activity.textContent =
            "Speech analysis requires FFmpeg on the server.";
        appendReanalyzeButton(activity, entry);
        return activity;
    }

    if (entry.speech_status === "failed") {
        activity.textContent =
            "The recording could not be analyzed.";
        appendReanalyzeButton(activity, entry);
        return activity;
    }

    const events = Array.isArray(entry.speech_events)
        ? entry.speech_events.filter(Number.isFinite)
        : [];

    if (events.length === 0) {
        activity.classList.add("is-quiet");
        activity.textContent = entry.voices
            ? "No human voice."
            : "No speech was detected.";
        appendReanalyzeButton(activity, entry);
        return activity;
    }

    const label = document.createElement("strong");
    // Recordings from before the voice detector was installed.
    label.textContent = "Louder sounds: ";
    activity.append(label);

    for (const timestamp of events.slice(0, 12)) {
        const jumpButton = document.createElement("button");
        jumpButton.type = "button";
        jumpButton.className = "monitor-speech-time";
        jumpButton.textContent = formatRecordingOffset(timestamp);
        jumpButton.title = "Play from this moment";
        jumpButton.addEventListener("click", () => {
            player.currentTime = timestamp;
            player.play().catch(() => {});
        });
        activity.append(jumpButton);
    }

    if (events.length > 12) {
        const remaining = document.createElement("span");
        remaining.textContent = `+${events.length - 12}`;
        activity.append(remaining);
    }

    appendReanalyzeButton(activity, entry);

    return activity;
}


function renderRecordingControls(data) {
    const settings = data.recording ?? {
        desired_mode: "off",
        actual_mode: "off",
        retention_hours: 48,
        camera_facing: "environment",
    };

    recordingArchiveMode = settings.desired_mode;

    if (!data.armed) {
        recordingStatus.textContent =
            "Arm the Android app to record.";
        recordingModeSelect.disabled = true;
        recordingRetentionSelect.disabled = true;
        recordingCameraFacingSelect.disabled = true;
        applyRecordingButton.disabled = true;
        return;
    }

    if (!recordingSelectionInitialized) {
        recordingModeSelect.value = settings.desired_mode;
        recordingRetentionSelect.value = String(
            settings.retention_hours,
        );
        recordingCameraFacingSelect.value =
            settings.camera_facing ?? "environment";
        recordingSelectionInitialized = true;
    }

    if (data.active && !data.speaker_only && settings.desired_mode !== "off") {
        recordingStatus.textContent = settings.desired_mode === "audio"
            ? "LIVE · the streamed sound is archived in the browser"
            : "LIVE · the video and audio stream is archived in the browser";
    } else if (settings.desired_mode !== settings.actual_mode) {
        recordingStatus.textContent = settings.desired_mode === "off"
            ? "Stopping and saving the current segment..."
            : "The phone is preparing the recording...";
    } else {
        recordingStatus.textContent = recordingModeLabel(
            settings.actual_mode,
        );
    }

    const controlsDisabled = !data.armed || data.active;
    recordingModeSelect.disabled = controlsDisabled;
    recordingRetentionSelect.disabled = controlsDisabled;
    recordingCameraFacingSelect.disabled = controlsDisabled;
    applyRecordingButton.disabled = controlsDisabled;
}


function renderRecordings(entries) {
    for (const objectUrl of recordingObjectUrls) {
        URL.revokeObjectURL(objectUrl);
    }
    recordingObjectUrls.clear();
    recordingList.replaceChildren();

    if (entries.length === 0) {
        const empty = document.createElement("p");
        empty.className = "monitor-recording-empty";
        empty.textContent = latestRecordings.length > 0
            ? "No human voice in the saved recordings."
            : "There are no recordings yet.";
        recordingList.append(empty);
        return;
    }

    for (const entry of entries) {
        const item = document.createElement("article");
        item.className = "monitor-recording-item";
        item.dataset.recordingId = String(entry.id);

        const information = document.createElement("div");
        const title = document.createElement("strong");
        const startedAt = new Date(entry.started_at);
        const endedAt = new Date(entry.ended_at);
        title.textContent = entry.mode === "audio"
            ? "Microphone"
            : "Video + microphone · 480p";

        const details = document.createElement("p");
        details.textContent = (
            `${startedAt.toLocaleString("en-GB")} – `
            + `${endedAt.toLocaleTimeString("en-GB")} · `
            + formatBytes(entry.size_bytes)
        );
        information.append(title, details);

        const player = document.createElement(
            entry.mode === "audio" ? "audio" : "video",
        );
        player.controls = true;
        player.preload = "none";
        player.src = entry.play_url;
        player.dataset.audioSource = "remote";
        player.addEventListener("play", async () => {
            stopRecordingsRefresh();

            if (
                entry.mode !== "audio"
                || player.dataset.audioSource === "ready"
            ) {
                return;
            }

            if (player.dataset.audioSource === "loading") {
                player.pause();
                return;
            }

            const resumeAt = Number.isFinite(player.currentTime)
                ? player.currentTime
                : 0;
            player.dataset.audioSource = "loading";
            player.pause();

            try {
                const playbackUrl = new URL(
                    entry.play_url,
                    window.location.href,
                );
                playbackUrl.searchParams.set("browser", "1");
                const response = await fetch(playbackUrl, {
                    cache: "no-store",
                });

                if (!response.ok) {
                    throw new Error(
                        `The recording could not be loaded: HTTP ${response.status}`,
                    );
                }

                const blob = await response.blob();

                if (!player.isConnected) {
                    return;
                }

                const objectUrl = URL.createObjectURL(blob);
                recordingObjectUrls.add(objectUrl);
                player.dataset.audioSource = "ready";
                player.addEventListener("loadedmetadata", () => {
                    if (resumeAt > 0 && Number.isFinite(player.duration)) {
                        player.currentTime = Math.min(
                            resumeAt,
                            Math.max(0, player.duration - 0.05),
                        );
                    }

                    player.play().catch(() => {
                        // Some browsers require a second click after an
                        // asynchronous download. The local source is ready.
                    });
                }, {once: true});
                player.src = objectUrl;
                player.load();
            } catch (error) {
                player.dataset.audioSource = "remote";
                startRecordingsRefresh();
                showError(error.message);
            }
        });
        player.addEventListener("ended", () => {
            startRecordingsRefresh();
        });
        information.append(createSpeechActivity(entry, player));

        const deleteButton = document.createElement("button");
        deleteButton.type = "button";
        deleteButton.className = "danger-button";
        deleteButton.textContent = "Delete";
        deleteButton.addEventListener("click", async () => {
            if (!window.confirm("Delete this recording?")) {
                return;
            }

            deleteButton.disabled = true;

            try {
                const response = await fetch(entry.play_url, {
                    method: "DELETE",
                });
                await readJsonResponse(response);
                await loadRecordings();
            } catch (error) {
                showError(error.message);
                deleteButton.disabled = false;
            }
        });

        item.append(information, player, deleteButton);
        recordingList.append(item);
    }
}


function recordingPlaybackIsActive() {
    return [...recordingList.querySelectorAll("audio, video")].some(
        (player) => !player.paused && !player.ended,
    );
}


function stopRecordingsRefresh() {
    if (!recordingsTimer) {
        return;
    }

    window.clearInterval(recordingsTimer);
    recordingsTimer = null;
}


function startRecordingsRefresh() {
    if (recordingsTimer || recordingPlaybackIsActive()) {
        return;
    }

    recordingsTimer = window.setInterval(() => {
        loadRecordings({skipWhilePlaying: true}).catch((error) => {
            showError(error.message);
        });
    }, 15000);
}


async function loadRecordings({skipWhilePlaying = false} = {}) {
    if (skipWhilePlaying && recordingPlaybackIsActive()) {
        return;
    }

    const response = await fetch("/api/monitor/recordings");
    const data = await readJsonResponse(response);

    // Playback may have started while the recordings request was in flight.
    // Replacing the player element would stop it immediately.
    if (skipWhilePlaying && recordingPlaybackIsActive()) {
        return;
    }

    const label = data.count === 1 ? "recording" : "recordings";
    recordingCount.textContent = `${data.count} ${label}`;
    recordingStorage.textContent = `${formatBytes(data.size_bytes)} used`;
    latestRecordings = data.recordings;
    showRecordings();
}


function showRecordings() {
    const withVoice = latestRecordings.filter((entry) => entry.voices?.length > 0);
    const available = latestRecordings.some((entry) => entry.voices);
    voiceFilterLabel.hidden = !available;
    voiceFilterCount.textContent = String(withVoice.length);
    const filtered = available && voiceFilter.checked;
    const shown = filtered ? withVoice : latestRecordings;
    const recordingsKey = JSON.stringify([filtered, shown]);

    if (recordingsKey !== renderedRecordingsKey) {
        renderRecordings(shown);
        renderedRecordingsKey = recordingsKey;
    }
}


voiceFilter.addEventListener("change", showRecordings);


function browserRecordingMimeType(mode) {
    const candidates = mode === "audio"
        ? ["audio/webm;codecs=opus", "audio/webm"]
        : ["video/webm;codecs=vp8,opus", "video/webm"];

    return candidates.find((candidate) => (
        MediaRecorder.isTypeSupported(candidate)
    )) ?? "";
}


async function uploadBrowserRecording(
    blob,
    mode,
    startedAt,
    endedAt,
) {
    if (!blob.size) {
        return;
    }

    const formData = new FormData();
    formData.append("mode", mode);
    formData.append("container", "webm");
    formData.append(
        "camera_facing",
        mode === "video" ? cameraFacingSelect.value : "",
    );
    formData.append("started_at_ms", String(startedAt));
    formData.append("ended_at_ms", String(endedAt));
    formData.append(
        "recording",
        blob,
        `monitor-${startedAt}.webm`,
    );

    const response = await fetch(
        "/api/monitor/recordings",
        {
            method: "POST",
            body: formData,
        },
    );
    await readJsonResponse(response);
    await loadRecordings();
}


function maybeStartBrowserRecording() {
    if (
        browserMediaRecorder
        || browserRecordingStopPromise
        || recordingArchiveMode === "off"
        || !peerConnection
        || !remoteVideo.srcObject
    ) {
        return;
    }

    if (typeof MediaRecorder === "undefined") {
        showError(
            "The browser cannot archive the live stream. "
            + "Local recording will continue after the live stream stops.",
        );
        return;
    }

    const remoteStream = remoteVideo.srcObject;
    const audioTracks = remoteStream.getAudioTracks();
    const videoTracks = remoteStream.getVideoTracks();

    if (audioTracks.length === 0) {
        return;
    }

    if (recordingArchiveMode === "video" && videoTracks.length === 0) {
        return;
    }

    const tracks = recordingArchiveMode === "audio"
        ? audioTracks
        : [...videoTracks, ...audioTracks];
    const archiveStream = new MediaStream(tracks);
    const mimeType = browserRecordingMimeType(recordingArchiveMode);
    const options = recordingArchiveMode === "video"
        ? {
            videoBitsPerSecond: browserRecordingVideoBitrate,
            audioBitsPerSecond: 24000,
        }
        : {audioBitsPerSecond: 24000};

    if (mimeType) {
        options.mimeType = mimeType;
    }

    try {
        browserRecordingChunks = [];
        browserRecordingStartedAt = Date.now();
        browserRecordingMode = recordingArchiveMode;
        browserMediaRecorder = new MediaRecorder(
            archiveStream,
            options,
        );
        browserMediaRecorder.addEventListener(
            "dataavailable",
            (event) => {
                if (event.data.size > 0) {
                    browserRecordingChunks.push(event.data);
                }
            },
        );
        browserMediaRecorder.start(5000);
        browserRecordingTimer = window.setTimeout(() => {
            stopBrowserRecordingSegment({restart: true}).catch((error) => {
                showError(error.message);
            });
        }, browserRecordingSegmentMilliseconds);
    } catch (error) {
        browserMediaRecorder = null;
        browserRecordingMode = "off";
        showError(`Stream archiving did not start: ${error.message}`);
    }
}


function stopBrowserRecordingSegment({restart = false} = {}) {
    if (browserRecordingStopPromise) {
        return browserRecordingStopPromise;
    }

    if (!browserMediaRecorder) {
        return Promise.resolve();
    }

    if (browserRecordingTimer) {
        window.clearTimeout(browserRecordingTimer);
        browserRecordingTimer = null;
    }

    const recorder = browserMediaRecorder;

    if (recorder.state === "inactive") {
        browserMediaRecorder = null;
        browserRecordingChunks = [];
        browserRecordingStartedAt = null;
        browserRecordingMode = "off";
        return Promise.resolve();
    }

    const chunks = browserRecordingChunks;
    const mode = browserRecordingMode;
    const startedAt = browserRecordingStartedAt;
    browserMediaRecorder = null;
    browserRecordingStartedAt = null;
    browserRecordingMode = "off";

    browserRecordingStopPromise = new Promise((resolve, reject) => {
        recorder.addEventListener("stop", async () => {
            try {
                const endedAt = Date.now();
                const blob = new Blob(chunks, {
                    type: recorder.mimeType || `${mode}/webm`,
                });
                await uploadBrowserRecording(
                    blob,
                    mode,
                    startedAt,
                    endedAt,
                );
                resolve();
            } catch (error) {
                reject(error);
            } finally {
                browserRecordingStopPromise = null;

                if (
                    restart
                    && peerConnection
                    && recordingArchiveMode === mode
                ) {
                    maybeStartBrowserRecording();
                }
            }
        }, {once: true});

        recorder.stop();
    });

    return browserRecordingStopPromise;
}


function waitForIceGatheringComplete(connection) {
    if (connection.iceGatheringState === "complete") {
        return Promise.resolve();
    }

    return new Promise((resolve) => {
        const timeoutId = window.setTimeout(() => {
            connection.removeEventListener(
                "icegatheringstatechange",
                handleStateChange,
            );
            resolve();
        }, 8000);

        function handleStateChange() {
            if (connection.iceGatheringState !== "complete") {
                return;
            }

            window.clearTimeout(timeoutId);
            connection.removeEventListener(
                "icegatheringstatechange",
                handleStateChange,
            );
            resolve();
        }

        connection.addEventListener(
            "icegatheringstatechange",
            handleStateChange,
        );
    });
}


function updateSpeakerControls() {
    const ready = speakerSender && peerConnection?.connectionState === "connected";
    speakerMicButton.hidden = !ready;
    speakerFileButton.hidden = !ready;
    speakerMicButton.disabled = !ready || outgoingAudio?.kind === "file";
    speakerFileButton.disabled = !ready || Boolean(outgoingAudio);
    speakerMicButton.textContent = outgoingAudio?.kind === "mic"
        ? "Stop my microphone"
        : "Start my microphone";
}


function stopOutgoingAudio() {
    const audio = outgoingAudio;
    if (!audio) {
        return;
    }

    outgoingAudio = null;
    audio.track?.stop();
    audio.context?.close().catch(() => {});
    updateSpeakerControls();
}


async function sendSpeakerAudio(kind, file = null) {
    if (!speakerSender || peerConnection?.connectionState !== "connected") {
        return;
    }
    if (outgoingAudio) {
        if (kind === "mic" && outgoingAudio.kind === "mic") {
            stopOutgoingAudio();
        }
        return;
    }

    const sender = speakerSender;
    const audio = {kind};
    outgoingAudio = audio;
    updateSpeakerControls();
    try {
        if (kind === "mic") {
            if (!navigator.mediaDevices?.getUserMedia) {
                throw new Error("Open the page over HTTPS to use the microphone.");
            }
            const stream = await navigator.mediaDevices.getUserMedia({
                audio: {echoCancellation: true, noiseSuppression: true},
            });
            audio.track = stream.getAudioTracks()[0];
            if (!audio.track) {
                throw new Error("The microphone provided no audio track.");
            }
            audio.track.addEventListener("ended", () => {
                if (outgoingAudio === audio) {
                    stopOutgoingAudio();
                }
            });
        } else {
            if (!file || file.size > 10 * 1024 * 1024) {
                throw new Error("Choose an audio file of at most 10 MB.");
            }
            audio.context = new AudioContext();
            await audio.context.resume();
            const decoded = await audio.context.decodeAudioData(await file.arrayBuffer());
            if (decoded.duration > 60) {
                throw new Error("Choose a sound of at most 60 seconds.");
            }
            const destination = audio.context.createMediaStreamDestination();
            destination.channelCount = 1;
            audio.track = destination.stream.getAudioTracks()[0];
            audio.bufferSource = audio.context.createBufferSource();
            audio.bufferSource.buffer = decoded;
            audio.bufferSource.connect(destination);
            audio.bufferSource.onended = () => {
                window.setTimeout(() => {
                    if (outgoingAudio === audio) {
                        stopOutgoingAudio();
                    }
                }, 300);
            };
        }

        if (outgoingAudio !== audio || speakerSender !== sender) {
            audio.track.stop();
            return;
        }
        await sender.replaceTrack(audio.track);
        if (outgoingAudio === audio) {
            audio.bufferSource?.start();
        }
    } catch (error) {
        if (outgoingAudio === audio) {
            stopOutgoingAudio();
            showError(error.message);
        }
    }
}


function closeViewerConnection(message = null) {
    stopBrowserRecordingSegment().catch((error) => {
        showError(error.message);
    });

    if (viewerHeartbeatTimer) {
        window.clearInterval(viewerHeartbeatTimer);
        viewerHeartbeatTimer = null;
    }

    stopOutgoingAudio();
    speakerSender = null;
    updateSpeakerControls();

    if (peerConnection) {
        peerConnection.close();
        peerConnection = null;
    }

    connectedSessionId = null;
    remoteVideo.srcObject = null;
    remoteVideo.hidden = true;
    placeholder.hidden = false;
    liveBadge.hidden = true;

    if (message) {
        connectionStatus.textContent = message;
    }

    connectButton.disabled = !availableSession;
}


async function sendViewerHeartbeat() {
    if (!connectedSessionId) {
        return;
    }

    const response = await fetch(
        "/api/monitor/viewer/heartbeat",
        {
            method: "POST",
            headers: {
                "Content-Type": "application/json",
            },
            body: JSON.stringify({
                session_id: connectedSessionId,
            }),
        },
    );
    const data = await readJsonResponse(response);

    if (!data.active) {
        closeViewerConnection(
            "The viewing session has ended.",
        );
    }
}


function updateConnectionState() {
    if (!peerConnection) {
        return;
    }

    const state = peerConnection.connectionState;
    updateSpeakerControls();

    if (state === "connected") {
        connectionStatus.textContent =
            speakerSender ? "A70 speaker connected." :
                "Connected directly to the phone camera.";
        liveBadge.hidden = false;
        maybeStartBrowserRecording();
        return;
    }

    if (state === "connecting") {
        connectionStatus.textContent = "Connecting...";
        return;
    }

    if (["failed", "disconnected", "closed"].includes(state)) {
        const stoppingSpeaker = Boolean(speakerSender);
        closeViewerConnection(
            "The connection to the source has ended.",
        );
        if (stoppingSpeaker) {
            availableSession = null;
            connectButton.disabled = true;
            setRemoteCaptureState("armed").catch(() => {});
        }
    }
}


async function connectToSource() {
    if (!availableSession || peerConnection) {
        return;
    }

    clearError();
    connectButton.disabled = true;
    connectionStatus.textContent = "Preparing the connection...";

    const requestedSession = availableSession;
    const connection = new RTCPeerConnection({
        iceServers: [],
    });

    peerConnection = connection;
    connectedSessionId = requestedSession.session_id;

    connection.addEventListener(
        "connectionstatechange",
        () => {
            if (peerConnection === connection) {
                updateConnectionState();
            }
        },
    );

    connection.addEventListener("track", (event) => {
        if (peerConnection !== connection || requestedSession.speaker_only) {
            return;
        }
        const currentStream = (
            remoteVideo.srcObject
            ?? new MediaStream()
        );

        if (!currentStream.getTracks().includes(event.track)) {
            currentStream.addTrack(event.track);
        }

        remoteVideo.srcObject = currentStream;

        remoteVideo.hidden = false;
        placeholder.hidden = true;

        remoteVideo.play().catch(() => {
            connectionStatus.textContent =
                "Connected. Press Play to enable sound.";
        });
        maybeStartBrowserRecording();
    });

    try {
        await connection.setRemoteDescription(
            requestedSession.offer,
        );
        if (peerConnection !== connection) {
            return;
        }

        if (requestedSession.speaker_only) {
            const audio = connection.getTransceivers().find(
                (transceiver) => transceiver.receiver.track.kind === "audio",
            );
            if (!audio) {
                throw new Error("The A70 app offered no audio connection.");
            }
            audio.direction = "sendonly";
            speakerSender = audio.sender;
        }

        const answer = await connection.createAnswer();
        await connection.setLocalDescription(answer);
        await waitForIceGatheringComplete(connection);
        if (peerConnection !== connection) {
            return;
        }

        const response = await fetch("/api/monitor/answer", {
            method: "POST",
            headers: {
                "Content-Type": "application/json",
            },
            body: JSON.stringify({
                session_id: requestedSession.session_id,
                answer: connection.localDescription,
            }),
        });

        await readJsonResponse(response);
        if (peerConnection !== connection) {
            return;
        }
        connectWhenReady = false;
        connectionStatus.textContent =
            "Answer sent. Waiting for the stream...";

        viewerHeartbeatTimer = window.setInterval(() => {
            sendViewerHeartbeat().catch((error) => {
                showError(error.message);
            });
        }, 3000);
    } catch (error) {
        if (peerConnection !== connection) {
            return;
        }
        closeViewerConnection(
            "The connection could not be established.",
        );
        showError(error.message);
    }
}


async function loadMonitorStatus() {
    const response = await fetch("/api/monitor/status");
    const data = await readJsonResponse(response);

    sourceIsArmed = data.armed;
    startSpeakerButton.disabled = !data.armed
        || !data.speaker_supported || data.desired_state !== "armed"
        || data.source_state !== "armed" || connectWhenReady;
    stopSourceButton.textContent = data.speaker_only
        ? "Stop speaker" : "Stop camera and microphone";
    renderRecordingControls(data);

    if (!data.armed) {
        cameraSelectionInitialized = false;
        recordingSelectionInitialized = false;
        cameraFacingSelect.disabled = true;
        availableSession = null;
        connectWhenReady = false;
        monitorStatus.textContent = "No source armed";
        startRemoteButton.disabled = true;
        stopSourceButton.disabled = true;
        connectButton.disabled = true;

        if (peerConnection) {
            closeViewerConnection(
                "The source page is no longer available.",
            );
        }

        return;
    }

    const ownerName = data.source?.username ?? "administrator";

    if (!cameraSelectionInitialized && data.camera_facing) {
        cameraFacingSelect.value = data.camera_facing;
        cameraSelectionInitialized = true;
    }

    if (data.source_state === "error") {
        monitorStatus.textContent =
            `Source armed by ${ownerName} · error`;
        startRemoteButton.disabled = true;
        stopSourceButton.disabled = false;
        cameraFacingSelect.disabled = true;

        if (data.source_error) {
            showError(data.source_error);
        }
    } else if (
        data.source_state === "starting"
        || data.desired_state === "live"
        && !data.active
    ) {
        monitorStatus.textContent =
            data.speaker_only ? "The speaker is starting..." :
                `Source armed by ${ownerName} · the camera is starting...`;
        startRemoteButton.disabled = true;
        stopSourceButton.disabled = false;
        cameraFacingSelect.disabled = true;
    } else if (!data.active) {
        monitorStatus.textContent =
            `Source armed by ${ownerName} · the camera is off`;
        startRemoteButton.disabled = false;
        stopSourceButton.disabled = true;
        cameraFacingSelect.disabled = false;
        connectButton.disabled = true;
        availableSession = null;
        connectWhenReady = false;

        if (peerConnection) {
            closeViewerConnection(
                "The camera and microphone were stopped.",
            );
        }

        return;
    }

    if (!data.active || !data.offer) {
        availableSession = null;
        connectButton.disabled = true;
        return;
    }

    if (
        connectedSessionId
        && connectedSessionId !== data.session_id
    ) {
        closeViewerConnection(
            "A new stream was started.",
        );
    }

    availableSession = data;
    monitorStatus.textContent =
        data.speaker_only ? "The A70 speaker is active" :
            `The camera is active · started by ${ownerName}`;
    if (data.speaker_only && !speakerSender) {
        placeholder.textContent = "Press Reconnect to use the speaker.";
    } else {
        placeholder.textContent = speakerSender
            ? "Start the microphone or choose an audio file."
            : "There is no active stream right now.";
    }
    startRemoteButton.disabled = true;
    stopSourceButton.disabled = false;
    cameraFacingSelect.disabled = true;
    connectButton.disabled = peerConnection !== null;

    if (connectWhenReady && !peerConnection) {
        await connectToSource();
    }
}


async function setRemoteCaptureState(state, cameraFacing = null, speakerOnly = false) {
    const payload = {state, speaker_only: speakerOnly};

    if (cameraFacing) {
        payload.camera_facing = cameraFacing;
    }

    const response = await fetch("/api/monitor/control", {
        method: "POST",
        headers: {
            "Content-Type": "application/json",
        },
        body: JSON.stringify(payload),
    });

    return readJsonResponse(response);
}


async function startRemoteCapture() {
    if (!sourceIsArmed) {
        return;
    }

    clearError();
    connectWhenReady = true;
    startRemoteButton.disabled = true;
    stopSourceButton.disabled = false;
    monitorStatus.textContent = "Command sent to the phone...";
    connectionStatus.textContent =
        "The camera is starting; it will connect automatically.";

    try {
        await setRemoteCaptureState(
            "live",
            cameraFacingSelect.value,
        );
        await loadMonitorStatus();
    } catch (error) {
        connectWhenReady = false;
        showError(error.message);
        startRemoteButton.disabled = false;
    }
}


async function stopRemoteCapture({confirmAction = true} = {}) {
    if (!sourceIsArmed) {
        return;
    }

    if (
        confirmAction && !availableSession?.speaker_only && !speakerSender
        && !window.confirm(
            "Stop the phone’s camera and microphone? "
            + "The page will stay armed.",
        )
    ) {
        return;
    }

    clearError();
    const stoppingSpeaker = availableSession?.speaker_only || speakerSender;
    stopOutgoingAudio();
    connectWhenReady = false;
    stopSourceButton.disabled = true;

    try {
        await setRemoteCaptureState("armed");
        await stopBrowserRecordingSegment();
        availableSession = null;
        closeViewerConnection(
            stoppingSpeaker ? "The speaker was stopped." :
                "The camera and microphone were stopped. The source stays armed.",
        );
        await loadMonitorStatus();
    } catch (error) {
        showError(error.message);
        stopSourceButton.disabled = false;
    }
}


refreshButton.addEventListener("click", async () => {
    clearError();
    refreshButton.disabled = true;

    try {
        await loadMonitorStatus();
    } catch (error) {
        showError(error.message);
    } finally {
        refreshButton.disabled = false;
    }
});


startRemoteButton.addEventListener("click", () => {
    startRemoteCapture();
});

startSpeakerButton.addEventListener("click", async () => {
    clearError();
    connectWhenReady = true;
    startSpeakerButton.disabled = true;
    startRemoteButton.disabled = true;
    connectionStatus.textContent = "Preparing the A70 speaker...";
    try {
        await setRemoteCaptureState("live", null, true);
        await loadMonitorStatus();
    } catch (error) {
        connectWhenReady = false;
        showError(error.message);
        await loadMonitorStatus().catch(() => {});
    }
});

speakerMicButton.addEventListener("click", () => sendSpeakerAudio("mic"));
speakerFileButton.addEventListener("click", () => speakerFileInput.click());
speakerFileInput.addEventListener("change", () => {
    const file = speakerFileInput.files[0];
    speakerFileInput.value = "";
    if (file) {
        sendSpeakerAudio("file", file);
    }
});


connectButton.addEventListener("click", () => {
    connectToSource();
});


stopSourceButton.addEventListener("click", () => {
    stopRemoteCapture();
});


applyRecordingButton.addEventListener("click", async () => {
    clearError();
    applyRecordingButton.disabled = true;

    try {
        const response = await fetch(
            "/api/monitor/recordings/control",
            {
                method: "POST",
                headers: {
                    "Content-Type": "application/json",
                },
                body: JSON.stringify({
                    mode: recordingModeSelect.value,
                    retention_hours: Number(
                        recordingRetentionSelect.value,
                    ),
                    camera_facing:
                        recordingCameraFacingSelect.value,
                }),
            },
        );
        await readJsonResponse(response);
        await loadMonitorStatus();
        window.setTimeout(() => {
            loadRecordings().catch((error) => {
                showError(error.message);
            });
        }, 1500);
    } catch (error) {
        showError(error.message);
    } finally {
        loadMonitorStatus().catch((error) => {
            showError(error.message);
        });
    }
});


createPairingCodeButton.addEventListener("click", async () => {
    clearError();
    createPairingCodeButton.disabled = true;

    try {
        const response = await fetch(
            "/api/monitor/devices/pairing-code",
            {method: "POST"},
        );
        const data = await readJsonResponse(response);

        pairingCode.textContent = data.code;
        pairingCode.hidden = false;
        pairingCodeStatus.textContent =
            "Valid for 5 minutes · single use";
        pairingCodeStatus.hidden = false;
    } catch (error) {
        showError(error.message);
    } finally {
        createPairingCodeButton.disabled = false;
    }
});


async function initializeMonitorPage() {
    remoteVideo.hidden = true;

    try {
        await Promise.all([
            loadMonitorStatus(),
            loadRecordings(),
        ]);
    } catch (error) {
        monitorStatus.textContent = "Access unavailable";
        connectionStatus.textContent =
            "Sign in as an administrator in the dashboard.";
        showError(error.message);
        return;
    }

    refreshTimer = window.setInterval(() => {
        loadMonitorStatus().catch((error) => {
            showError(error.message);
        });
    }, 1000);

    startRecordingsRefresh();
    openLinkedRecording();
}


// "#recording-15-42", from a search result: the moment something was said.
function openLinkedRecording() {
    const target = location.hash.match(/^#recording-(\d+)-(\d+)$/);

    if (!target) {
        return;
    }

    if (voiceFilter.checked) {
        voiceFilter.checked = false;
        showRecordings();
    }

    const item = recordingList.querySelector(
        `[data-recording-id="${target[1]}"]`,
    );

    if (!item) {
        showError("This recording is no longer kept.");
        return;
    }

    const player = item.querySelector("audio, video");
    item.scrollIntoView({block: "center"});
    item.classList.remove("is-found");
    void item.offsetWidth;
    item.classList.add("is-found");
    player.currentTime = Math.max(0, Number(target[2]) - 1);
    player.play().catch(() => {
        // The browser wants a click first; the player waits at the right moment.
    });
}


window.addEventListener("hashchange", openLinkedRecording);


window.addEventListener("pagehide", () => {
    stopOutgoingAudio();
    if (refreshTimer) {
        window.clearInterval(refreshTimer);
    }

    if (recordingsTimer) {
        window.clearInterval(recordingsTimer);
    }

    for (const objectUrl of recordingObjectUrls) {
        URL.revokeObjectURL(objectUrl);
    }
    recordingObjectUrls.clear();

    if (peerConnection) {
        peerConnection.close();
    }

    stopBrowserRecordingSegment().catch(() => {});

    if (sourceIsArmed && (connectedSessionId || connectWhenReady)) {
        fetch("/api/monitor/control", {
            method: "POST",
            headers: {
                "Content-Type": "application/json",
            },
            body: JSON.stringify({state: "armed"}),
            keepalive: true,
        }).catch(() => {});
    }
});


initializeMonitorPage();
