const overallIndicator = document.querySelector("#overall-indicator");
const overallTitle = document.querySelector("#overall-title");
const overallSummary = document.querySelector("#overall-summary");
const lastUpdated = document.querySelector("#last-updated");
const refreshButton = document.querySelector("#refresh-status-button");
const statusError = document.querySelector("#status-error");
const serviceGrid = document.querySelector("#service-grid");
const refreshBackupsButton = document.querySelector(
    "#refresh-backups-button",
);
const backupActionStatus = document.querySelector(
    "#backup-action-status",
);
const backupList = document.querySelector("#backup-list");
const backupListEmpty = document.querySelector("#backup-list-empty");
const createMigrationButton = document.querySelector(
    "#create-migration-button",
);
const migrationIncludeMedia = document.querySelector(
    "#migration-include-media",
);
const migrationIncludeRecordings = document.querySelector(
    "#migration-include-recordings",
);
const migrationIncludeModels = document.querySelector(
    "#migration-include-models",
);
const migrationActionStatus = document.querySelector(
    "#migration-action-status",
);
const migrationImportFile = document.querySelector("#migration-import-file");
const migrationImportSha256 = document.querySelector(
    "#migration-import-sha256",
);
const uploadMigrationButton = document.querySelector(
    "#upload-migration-button",
);
const migrationRestorePanel = document.querySelector(
    "#migration-restore-panel",
);
const migrationRestoreName = document.querySelector(
    "#migration-restore-name",
);
const migrationRestoreConfirmation = document.querySelector(
    "#migration-restore-confirmation",
);
const restoreMigrationButton = document.querySelector(
    "#restore-migration-button",
);
const migrationList = document.querySelector("#migration-list");
const migrationListEmpty = document.querySelector("#migration-list-empty");
const refreshResourcesButton = document.querySelector(
    "#refresh-resources-button",
);
const processSort = document.querySelector("#process-sort");
const resourceError = document.querySelector("#resource-error");
const resourceSummary = document.querySelector("#resource-summary");
const managedServiceList = document.querySelector(
    "#managed-service-list",
);
const processList = document.querySelector("#process-list");
const processListEmpty = document.querySelector("#process-list-empty");
const processNote = document.querySelector("#process-note");
const androidProcessList = document.querySelector("#android-process-list");
const androidProcessListEmpty = document.querySelector(
    "#android-process-list-empty",
);
const androidProcessNote = document.querySelector("#android-process-note");
const resourceUpdated = document.querySelector("#resource-updated");
const powerError = document.querySelector("#power-error");
const refreshPowerButton = document.querySelector("#refresh-power-button");
const batteryMetrics = document.querySelector("#battery-metrics");
const guardianState = document.querySelector(".guardian-state");
const guardianTitle = document.querySelector("#guardian-title");
const guardianDetail = document.querySelector("#guardian-detail");
const thermalSensors = document.querySelector("#thermal-sensors");
const thermalPolicyForm = document.querySelector("#thermal-policy-form");
const thermalEnabled = document.querySelector("#thermal-enabled");
const warningTemperature = document.querySelector("#warning-temperature");
const criticalTemperature = document.querySelector("#critical-temperature");
const recoveryTemperature = document.querySelector("#recovery-temperature");
const thermalStopAi = document.querySelector("#thermal-stop-ai");
const thermalStopTransmission = document.querySelector(
    "#thermal-stop-transmission",
);
const thermalStopAria2 = document.querySelector("#thermal-stop-aria2");
const chargeLimitSelect = document.querySelector("#charge-limit-select");
const applyChargeLimitButton = document.querySelector("#apply-charge-limit");
const chargeLimitNote = document.querySelector("#charge-limit-note");
const historyHours = document.querySelector("#history-hours");
const usageHistoryChart = document.querySelector("#usage-history-chart");
const temperatureHistoryChart = document.querySelector(
    "#temperature-history-chart",
);
const historyEmpty = document.querySelector("#history-empty");
const alertSettingsForm = document.querySelector("#alert-settings-form");
const alertsEnabled = document.querySelector("#alerts-enabled");
const alertServer = document.querySelector("#alert-server");
const alertCharger = document.querySelector("#alert-charger");
const alertBattery = document.querySelector("#alert-battery");
const alertThermal = document.querySelector("#alert-thermal");
const alertStorage = document.querySelector("#alert-storage");
const alertServices = document.querySelector("#alert-services");
const alertBatteryThreshold = document.querySelector(
    "#alert-battery-threshold",
);
const alertStorageThreshold = document.querySelector(
    "#alert-storage-threshold",
);
const alertThermalThreshold = document.querySelector(
    "#alert-thermal-threshold",
);
const alertCooldown = document.querySelector("#alert-cooldown");
const checkAlertsButton = document.querySelector("#check-alerts-button");
const testAlertButton = document.querySelector("#test-alert-button");
const alertsMessage = document.querySelector("#alerts-message");
const activeAlertCount = document.querySelector("#active-alert-count");
const activeAlertList = document.querySelector("#active-alert-list");
const activeAlertEmpty = document.querySelector("#active-alert-empty");
const alertHistoryList = document.querySelector("#alert-history-list");
const alertHistoryEmpty = document.querySelector("#alert-history-empty");

const refreshIntervalMilliseconds = 10_000;
// Citirile complete ale proceselor Android necesită root. O actualizare rară
// evită apelurile `su` și notificările de superuser repetate cât timp pagina
// rămâne deschisă; butonul „Actualizează” rămâne disponibil oricând.
let refreshTimer = null;
let resourceRefreshTimer = null;
let refreshInProgress = false;
let backupRefreshInProgress = false;
let migrationRefreshInProgress = false;
let selectedMigrationName = null;
let resourceRefreshInProgress = false;
let powerRefreshInProgress = false;
let alertsRefreshInProgress = false;
let latestProcesses = [];

const stateLabels = {
    healthy: "Working",
    warning: "Warning",
    critical: "Critical",
    offline: "Offline",
    idle: "Stopped on purpose",
    unavailable: "Unavailable",
};

const overallTitles = {
    healthy: "System operational",
    warning: "Attention needed",
    critical: "Action required",
};

async function readJsonResponse(response) {
    let payload = {};

    try {
        payload = await response.json();
    } catch (error) {
        payload = {};
    }

    if (!response.ok) {
        throw new Error(
            payload.error ||
            `The check failed: HTTP ${response.status}`,
        );
    }

    return payload;
}

function createMetricList(metrics) {
    const list = document.createElement("dl");
    list.className = "service-metrics";

    for (const item of metrics) {
        const row = document.createElement("div");
        const term = document.createElement("dt");
        const value = document.createElement("dd");

        term.textContent = item.label;
        value.textContent = item.value;
        row.append(term, value);
        list.append(row);
    }

    return list;
}

function createServiceCard(service) {
    const card = document.createElement("article");
    card.className = `service-card is-${service.state}`;

    const heading = document.createElement("div");
    heading.className = "service-card-heading";

    const title = document.createElement("h2");
    title.textContent = service.name;

    const badge = document.createElement("span");
    badge.className = "service-badge";
    badge.textContent = stateLabels[service.state] || service.state;

    const summary = document.createElement("p");
    summary.className = "service-summary";
    summary.textContent = service.summary;

    heading.append(title, badge);
    card.append(heading, summary);

    if (Array.isArray(service.metrics) && service.metrics.length > 0) {
        card.append(createMetricList(service.metrics));
    }

    return card;
}

function renderStatus(payload) {
    const overall = payload.overall || "warning";

    overallIndicator.className = `status-indicator is-${overall}`;
    overallTitle.textContent =
        overallTitles[overall] || "Unknown status";
    overallSummary.textContent = payload.summary || "—";

    const generatedAt = new Date(payload.generated_at);
    lastUpdated.textContent = Number.isNaN(generatedAt.getTime())
        ? "Updated just now"
        : `Updated at ${generatedAt.toLocaleTimeString("en-GB", {
            hour: "2-digit",
            minute: "2-digit",
            second: "2-digit",
        })}`;

    serviceGrid.replaceChildren(
        ...payload.services.map(createServiceCard),
    );
}

async function loadSystemStatus() {
    if (refreshInProgress) {
        return;
    }

    refreshInProgress = true;
    refreshButton.disabled = true;
    refreshButton.textContent = "Checking...";
    statusError.hidden = true;

    try {
        const response = await fetch("/api/system/status", {
            headers: {
                Accept: "application/json",
            },
            cache: "no-store",
        });
        const payload = await readJsonResponse(response);
        renderStatus(payload);
    } catch (error) {
        statusError.textContent = error.message;
        statusError.hidden = false;
    } finally {
        refreshInProgress = false;
        refreshButton.disabled = false;
        refreshButton.textContent = "Refresh";
    }
}

function formatBytes(byteCount) {
    const bytes = Number(byteCount);

    if (!Number.isFinite(bytes) || bytes < 0) {
        return "Unknown size";
    }

    if (bytes < 1024) {
        return `${bytes} B`;
    }

    const units = ["KB", "MB", "GB", "TB"];
    let value = bytes / 1024;
    let unitIndex = 0;

    while (value >= 1024 && unitIndex < units.length - 1) {
        value /= 1024;
        unitIndex += 1;
    }

    return `${value.toFixed(value >= 10 ? 1 : 2)} ${units[unitIndex]}`;
}

function formatBackupDate(dateValue) {
    const date = new Date(dateValue);

    if (Number.isNaN(date.getTime())) {
        return "Unknown date";
    }

    return date.toLocaleString("en-GB", {
        dateStyle: "medium",
        timeStyle: "medium",
    });
}

function formatDuration(secondsValue) {
    const seconds = Math.max(0, Number(secondsValue) || 0);
    const days = Math.floor(seconds / 86400);
    const hours = Math.floor((seconds % 86400) / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);

    if (days > 0) {
        return `${days}d ${hours}h`;
    }

    if (hours > 0) {
        return `${hours}h ${minutes}m`;
    }

    if (minutes > 0) {
        return `${minutes}m`;
    }

    return `${Math.round(seconds)}s`;
}

function formatFrequency(hertz) {
    const value = Number(hertz);

    if (!Number.isFinite(value) || value <= 0) {
        return "Frequency unavailable";
    }

    return value >= 1_000_000_000
        ? `${(value / 1_000_000_000).toFixed(2)} GHz`
        : `${(value / 1_000_000).toFixed(0)} MHz`;
}

function formatGpuDetail(gpu) {
    const current = formatFrequency(gpu.current_frequency_hz);
    const maximum = formatFrequency(gpu.maximum_frequency_hz);
    const hasCurrent = current !== "Frequency unavailable";
    const hasMaximum = maximum !== "Frequency unavailable";

    if (hasCurrent && hasMaximum) {
        return `${current} / max ${maximum}${gpu.source === "root" ? " · root" : ""}`;
    }

    if (hasCurrent) {
        return `${current}${gpu.source === "root" ? " · root" : ""}`;
    }

    return gpu.note || "Frequency unavailable";
}

function createResourceCard(label, value, detail, state = "normal") {
    const card = document.createElement("article");
    card.className = `resource-card is-${state}`;
    const labelElement = document.createElement("span");
    const valueElement = document.createElement("strong");
    const detailElement = document.createElement("small");

    labelElement.textContent = label;
    valueElement.textContent = value;
    detailElement.textContent = detail;
    card.append(labelElement, valueElement, detailElement);

    return card;
}

function createBatteryMetric(label, value, detail = "") {
    const card = document.createElement("article");
    card.className = "battery-metric";
    const labelElement = document.createElement("span");
    const valueElement = document.createElement("strong");
    const detailElement = document.createElement("small");
    labelElement.textContent = label;
    valueElement.textContent = value;
    detailElement.textContent = detail;
    card.append(labelElement, valueElement, detailElement);
    return card;
}

function optionalNumber(value, digits = 1, suffix = "") {
    const number = Number(value);
    return value !== null && value !== undefined && Number.isFinite(number)
        ? `${number.toFixed(digits)}${suffix}`
        : "Unavailable";
}

function renderPower(payload) {
    const battery = payload.battery || {};
    const thermal = payload.thermal || {};
    const guardian = payload.guardian || {};
    const policy = payload.policy || {};
    const capacityDetail = (
        battery.full_capacity_ah !== null &&
        battery.full_capacity_ah !== undefined
    )
        ? `${optionalNumber(battery.full_capacity_ah, 2, " Ah")} now`
        : "Capacity not reported";
    const metrics = [
        createBatteryMetric(
            "Charging",
            optionalNumber(battery.percentage, 0, "%"),
            battery.status || "Unknown status",
        ),
        createBatteryMetric(
            "Battery temperature",
            optionalNumber(battery.temperature_c, 1, " °C"),
            battery.health || "Unknown health",
        ),
        createBatteryMetric(
            "Battery power",
            optionalNumber(battery.power_w, 2, " W"),
            `${optionalNumber(battery.voltage_v, 3, " V")} · ` +
            `${optionalNumber(battery.current_a, 3, " A")}`,
        ),
        createBatteryMetric(
            "Estimated health",
            optionalNumber(battery.health_percent, 1, "%"),
            capacityDetail,
        ),
        createBatteryMetric(
            "Cycles",
            optionalNumber(battery.cycle_count, 0),
            battery.technology || "Not reported",
        ),
        createBatteryMetric(
            "CPU thermal",
            optionalNumber(thermal.cpu_temperature_c, 1, " °C"),
            thermal.severity_label || "Level unavailable",
        ),
        createBatteryMetric(
            "GPU thermal",
            optionalNumber(thermal.gpu_temperature_c, 1, " °C"),
            "Driver sensor",
        ),
        createBatteryMetric(
            "Case",
            optionalNumber(thermal.skin_temperature_c, 1, " °C"),
            "Skin sensor",
        ),
    ];
    batteryMetrics.replaceChildren(...metrics);

    const level = guardian.level || "unknown";
    guardianState.className = `guardian-state is-${level}`;
    guardianTitle.textContent = {
        normal: "Protection active · normal",
        warning: "Protection active · warning",
        critical: "Protection active · critical",
        recovering: "The phone is cooling down",
        disabled: "Protection disabled",
        unknown: "Thermal data unavailable",
    }[level] || "Guardian waiting";
    const guardianDetails = [
        guardian.message || "There is no reading yet.",
    ];
    const suspendedServices = Array.isArray(guardian.suspended_services)
        ? guardian.suspended_services
        : [];

    if (suspendedServices.length > 0) {
        guardianDetails.push(
            `Suspended: ${suspendedServices.join(", ")}.`,
        );
    }

    if (guardian.last_error) {
        guardianDetails.push(`Error: ${guardian.last_error}`);
    }

    guardianDetail.textContent = guardianDetails.join(" ");

    thermalEnabled.checked = Boolean(policy.enabled);
    warningTemperature.value = policy.warning_temperature_c ?? 40;
    criticalTemperature.value = policy.critical_temperature_c ?? 43;
    recoveryTemperature.value = policy.recovery_temperature_c ?? 37.5;
    thermalStopAi.checked = Boolean(policy.stop_ai);
    thermalStopTransmission.checked = Boolean(policy.stop_transmission);
    thermalStopAria2.checked = Boolean(policy.stop_aria2_on_critical);

    const sensors = Array.isArray(thermal.sensors) ? thermal.sensors : [];
    thermalSensors.replaceChildren(...sensors.map((sensor) => {
        const item = document.createElement("span");
        item.textContent = `${sensor.name}: ${sensor.temperature_c.toFixed(1)} °C`;
        return item;
    }));

    if (sensors.length === 0) {
        const item = document.createElement("span");
        item.textContent = "Android exposed no thermal sensors.";
        thermalSensors.append(item);
    }

    const chargeControl = battery.charge_control || {};
    chargeLimitSelect.disabled = !chargeControl.supported;
    applyChargeLimitButton.disabled = !chargeControl.supported;
    const currentLimit = Number(chargeControl.current_limit_percent);
    const allowedLimits = Array.isArray(chargeControl.allowed_limits)
        ? chargeControl.allowed_limits.map(Number)
        : [];
    chargeLimitNote.textContent = [
        chargeControl.note || "Support unavailable.",
        Number.isFinite(currentLimit)
            ? `Current limit: ${currentLimit}%.`
            : "",
    ].filter(Boolean).join(" ");

    if (allowedLimits.includes(currentLimit)) {
        chargeLimitSelect.value = String(chargeControl.current_limit_percent);
    } else if (policy.charge_limit_percent) {
        chargeLimitSelect.value = String(policy.charge_limit_percent);
    } else {
        chargeLimitSelect.value = "85";
    }
}

function svgElement(name, attributes = {}) {
    const element = document.createElementNS("http://www.w3.org/2000/svg", name);

    for (const [attribute, value] of Object.entries(attributes)) {
        element.setAttribute(attribute, String(value));
    }

    return element;
}

function drawHistoryChart(svg, metrics, series, minimum, maximum, suffix) {
    svg.replaceChildren();
    const left = 68;
    const right = 980;
    const top = 18;
    const bottom = 198;
    const timestamps = metrics.map((metric) => Date.parse(metric.recorded_at));
    const firstTime = Math.min(...timestamps);
    const lastTime = Math.max(...timestamps);
    const timeRange = Math.max(1, lastTime - firstTime);

    for (let index = 0; index <= 4; index += 1) {
        const y = top + (bottom - top) * index / 4;
        const value = maximum - (maximum - minimum) * index / 4;
        svg.append(svgElement("line", {
            x1: left,
            x2: right,
            y1: y,
            y2: y,
            class: "chart-grid-line",
        }));
        const label = svgElement("text", {
            x: 4,
            y: y + 7,
            class: "chart-axis-label",
        });
        label.textContent = `${Math.round(value)}${suffix}`;
        svg.append(label);
    }

    for (const item of series) {
        const points = metrics.flatMap((metric, index) => {
            const value = Number(metric[item.key]);

            if (metric[item.key] === null || !Number.isFinite(value)) {
                return [];
            }

            const x = left + (timestamps[index] - firstTime) / timeRange * (right - left);
            const clamped = Math.min(maximum, Math.max(minimum, value));
            const y = bottom - (clamped - minimum) / (maximum - minimum) * (bottom - top);
            return [`${x.toFixed(1)},${y.toFixed(1)}`];
        });

        if (points.length > 0) {
            svg.append(svgElement("polyline", {
                points: points.join(" "),
                class: "chart-line",
                stroke: item.color,
            }));
        }
    }

    const startLabel = svgElement("text", { x: left, y: 232, class: "chart-axis-label" });
    const endLabel = svgElement("text", { x: right, y: 232, class: "chart-axis-label", "text-anchor": "end" });
    startLabel.textContent = new Date(firstTime).toLocaleString("en-GB", { hour: "2-digit", minute: "2-digit" });
    endLabel.textContent = new Date(lastTime).toLocaleString("en-GB", { hour: "2-digit", minute: "2-digit" });
    svg.append(startLabel, endLabel);
}

function renderHistory(metrics) {
    historyEmpty.hidden = metrics.length !== 0;

    if (metrics.length === 0) {
        usageHistoryChart.replaceChildren();
        temperatureHistoryChart.replaceChildren();
        return;
    }

    drawHistoryChart(
        usageHistoryChart,
        metrics,
        [
            { key: "cpu_usage_percent", color: "#22d3ee" },
            { key: "gpu_usage_percent", color: "#a78bfa" },
        ],
        0,
        100,
        "%",
    );

    const temperatures = metrics.flatMap((metric) => [
        metric.battery_temperature_c,
        metric.cpu_temperature_c,
        metric.gpu_temperature_c,
    ]).map(Number).filter(Number.isFinite);
    const maximum = Math.max(50, Math.ceil(Math.max(...temperatures, 50) / 10) * 10);
    drawHistoryChart(
        temperatureHistoryChart,
        metrics,
        [
            { key: "battery_temperature_c", color: "#fbbf24" },
            { key: "cpu_temperature_c", color: "#fb7185" },
            { key: "gpu_temperature_c", color: "#c084fc" },
        ],
        20,
        maximum,
        "°",
    );
}

async function loadPowerCenter() {
    if (powerRefreshInProgress) {
        return;
    }

    powerRefreshInProgress = true;
    refreshPowerButton.disabled = true;
    refreshPowerButton.textContent = "Measuring...";
    powerError.hidden = true;

    try {
        const [powerResponse, historyResponse] = await Promise.all([
            fetch("/api/system/power", { headers: { Accept: "application/json" }, cache: "no-store" }),
            fetch(`/api/system/history?hours=${encodeURIComponent(historyHours.value)}`, { headers: { Accept: "application/json" }, cache: "no-store" }),
        ]);
        const power = await readJsonResponse(powerResponse);
        const history = await readJsonResponse(historyResponse);
        renderPower(power);
        renderHistory(Array.isArray(history.metrics) ? history.metrics : []);
    } catch (error) {
        powerError.textContent = error.message;
        powerError.hidden = false;
    } finally {
        powerRefreshInProgress = false;
        refreshPowerButton.disabled = false;
        refreshPowerButton.textContent = "Refresh temperatures";
    }
}

async function saveThermalPolicy(event) {
    event.preventDefault();
    const button = thermalPolicyForm.querySelector("button[type='submit']");
    button.disabled = true;
    powerError.hidden = true;

    try {
        const response = await fetch("/api/system/power/policy", {
            method: "POST",
            headers: { Accept: "application/json", "Content-Type": "application/json" },
            body: JSON.stringify({
                enabled: thermalEnabled.checked,
                warning_temperature_c: Number(warningTemperature.value),
                critical_temperature_c: Number(criticalTemperature.value),
                recovery_temperature_c: Number(recoveryTemperature.value),
                stop_ai: thermalStopAi.checked,
                stop_transmission: thermalStopTransmission.checked,
                stop_aria2_on_critical: thermalStopAria2.checked,
            }),
        });
        await readJsonResponse(response);
        await loadPowerCenter();
    } catch (error) {
        powerError.textContent = error.message;
        powerError.hidden = false;
    } finally {
        button.disabled = false;
    }
}

async function applyChargeLimit() {
    const limit = Number(chargeLimitSelect.value);

    if (!window.confirm(`Set the charge limit to ${limit}%?`)) {
        return;
    }

    applyChargeLimitButton.disabled = true;
    powerError.hidden = true;

    try {
        const response = await fetch("/api/system/power/charge-limit", {
            method: "POST",
            headers: { Accept: "application/json", "Content-Type": "application/json" },
            body: JSON.stringify({ limit_percent: limit }),
        });
        await readJsonResponse(response);
        await loadPowerCenter();
    } catch (error) {
        powerError.textContent = error.message;
        powerError.hidden = false;
    } finally {
        applyChargeLimitButton.disabled = chargeLimitSelect.disabled;
    }
}

function usageState(percent, warningAt = 75, criticalAt = 90) {
    if (!Number.isFinite(percent)) {
        return "unknown";
    }

    if (percent >= criticalAt) {
        return "critical";
    }

    if (percent >= warningAt) {
        return "warning";
    }

    return "normal";
}

function renderResourceSummary(payload) {
    const cpu = payload.cpu || {};
    const memory = payload.memory || {};
    const storage = payload.storage || {};
    const network = payload.network || {};
    const gpu = payload.gpu || {};
    const temperature = payload.temperature || {};
    const cpuPercent = Number(cpu.usage_percent);
    const memoryPercent = Number(memory.used_percent);
    const storagePercent = Number(storage.used_percent);
    const gpuHasUsage = (
        gpu.usage_percent !== null &&
        gpu.usage_percent !== undefined &&
        Number.isFinite(Number(gpu.usage_percent))
    );
    const gpuPercent = gpuHasUsage ? Number(gpu.usage_percent) : null;
    const temperatureCelsius = Number(temperature.celsius);
    const networkDown = Number(network.received_bytes_per_second) || 0;
    const networkUp = Number(network.sent_bytes_per_second) || 0;
    const cpuIsEstimate = cpu.source === "termux_estimate";
    const cards = [
        createResourceCard(
            cpuIsEstimate ? "Estimated Termux CPU" : "Total CPU",
            cpu.available ? `${cpuPercent.toFixed(1)}%` : "Unavailable",
            cpu.available
                ? `${cpu.logical_cores || "?"} cores · ${cpu.note || ""}`
                : (cpu.note || "Android did not expose the usage"),
            usageState(cpuPercent),
        ),
        createResourceCard(
            "RAM",
            memory.available ? `${memoryPercent.toFixed(1)}%` : "Unavailable",
            memory.available
                ? `${formatBytes(memory.used_bytes)} of ` +
                  `${formatBytes(memory.total_bytes)}`
                : "Android did not expose the memory",
            usageState(memoryPercent),
        ),
        createResourceCard(
            "Storage",
            storage.available
                ? `${storagePercent.toFixed(1)}%`
                : "Unavailable",
            storage.available
                ? `${formatBytes(storage.free_bytes)} free`
                : "The storage could not be read",
            usageState(storagePercent, 85, 95),
        ),
        createResourceCard(
            "Network now",
            `↓ ${formatBytes(networkDown)}/s`,
            `↑ ${formatBytes(networkUp)}/s · LAN + internet`,
        ),
        createResourceCard(
            "GPU",
            gpuHasUsage
                ? `${gpuPercent.toFixed(1)}%`
                : "Usage unavailable",
            gpu.available
                ? formatGpuDetail(gpu)
                : (gpu.note || "Restricted by Android"),
            gpuHasUsage ? usageState(gpuPercent) : "unknown",
        ),
        createResourceCard(
            "Temperature",
            temperature.available && Number.isFinite(temperatureCelsius)
                ? `${temperatureCelsius.toFixed(1)} °C`
                : "Unavailable",
            temperature.health || "Battery temperature",
            temperatureCelsius >= 45
                ? "critical"
                : temperatureCelsius >= 40
                    ? "warning"
                    : "normal",
        ),
    ];

    resourceSummary.replaceChildren(...cards);
}

function sortedProcesses() {
    const processes = [...latestProcesses];

    if (processSort.value === "ram") {
        processes.sort((left, right) => right.rss_bytes - left.rss_bytes);
    } else if (processSort.value === "name") {
        processes.sort((left, right) => left.name.localeCompare(
            right.name,
            "en",
        ));
    } else {
        processes.sort((left, right) => (
            right.cpu_percent - left.cpu_percent ||
            right.rss_bytes - left.rss_bytes
        ));
    }

    return processes;
}

function renderProcesses() {
    const processes = sortedProcesses();
    const rows = processes.map((process) => {
        const row = document.createElement("tr");
        const values = [
            process.name,
            String(process.pid),
            `${Number(process.cpu_percent).toFixed(1)}%`,
            `${Number(process.ram_percent).toFixed(2)}%`,
            formatBytes(process.rss_bytes),
            formatDuration(process.uptime_seconds),
        ];

        for (const value of values) {
            const cell = document.createElement("td");
            cell.textContent = value;
            row.append(cell);
        }

        return row;
    });

    processList.replaceChildren(...rows);
    processListEmpty.hidden = processes.length !== 0;
}

function renderAndroidProcesses(androidCpu) {
    const processes = Array.isArray(androidCpu.processes)
        ? androidCpu.processes
        : [];
    const rows = processes.map((process) => {
        const row = document.createElement("tr");
        const values = [
            process.name,
            String(process.pid),
            `${Number(process.cpu_percent).toFixed(1)}%`,
        ];

        for (const value of values) {
            const cell = document.createElement("td");
            cell.textContent = value;
            row.append(cell);
        }

        return row;
    });

    androidProcessList.replaceChildren(...rows);
    androidProcessListEmpty.hidden = processes.length !== 0;
    androidProcessNote.textContent = androidCpu.note || (
        androidCpu.available
            ? "Processes reported by Android through root."
            : "The full list is not available."
    );
}

async function setManagedService(service, enabled) {
    if (
        !enabled &&
        !window.confirm(
            `Stop ${service.name}? ${service.impact}`,
        )
    ) {
        return;
    }

    for (const button of managedServiceList.querySelectorAll("button")) {
        button.disabled = true;
    }
    resourceError.hidden = true;

    try {
        const response = await fetch(
            `/api/system/resources/services/${encodeURIComponent(service.id)}`,
            {
                method: "POST",
                headers: {
                    Accept: "application/json",
                    "Content-Type": "application/json",
                },
                body: JSON.stringify({ enabled }),
            },
        );
        await readJsonResponse(response);
        await loadResources();
        loadSystemStatus();
    } catch (error) {
        resourceError.textContent = error.message;
        resourceError.hidden = false;
    } finally {
        for (const button of managedServiceList.querySelectorAll("button")) {
            button.disabled = false;
        }
    }
}

function renderManagedServices(services) {
    const rows = services.map((service) => {
        const row = document.createElement("article");
        row.className = "managed-service-row";
        const information = document.createElement("div");
        const title = document.createElement("h4");
        const detail = document.createElement("p");
        const state = document.createElement("span");
        const button = document.createElement("button");

        title.textContent = service.name;
        detail.textContent = service.impact;
        state.className = service.running ? "is-running" : "is-stopped";
        state.textContent = service.running
            ? (service.enabled ? "On" : "Started manually")
            : (service.enabled ? "Waiting to restart" : "Off");
        button.type = "button";
        button.textContent = service.running ? "Stop" : "Start";
        button.className = service.running ? "danger-button" : "";
        button.addEventListener("click", () => {
            setManagedService(service, !service.running);
        });

        information.append(title, detail);
        row.append(information, state, button);

        return row;
    });

    managedServiceList.replaceChildren(...rows);
}

function renderResources(payload) {
    renderResourceSummary(payload);
    renderAndroidProcesses(payload.android_cpu || {});
    latestProcesses = Array.isArray(payload.processes)
        ? payload.processes
        : [];
    renderProcesses();
    renderManagedServices(
        Array.isArray(payload.managed_services)
            ? payload.managed_services
            : [],
    );
    processNote.textContent = payload.process_note || processNote.textContent;

    const generatedAt = new Date(payload.generated_at);
    resourceUpdated.textContent = Number.isNaN(generatedAt.getTime())
        ? "Updated just now"
        : `Measured at ${generatedAt.toLocaleTimeString("en-GB", {
            hour: "2-digit",
            minute: "2-digit",
            second: "2-digit",
        })}`;
}

async function loadResources() {
    if (resourceRefreshInProgress) {
        return;
    }

    resourceRefreshInProgress = true;
    refreshResourcesButton.disabled = true;
    refreshResourcesButton.textContent = "Measuring...";
    resourceError.hidden = true;

    try {
        const response = await fetch("/api/system/resources", {
            headers: { Accept: "application/json" },
            cache: "no-store",
        });
        renderResources(await readJsonResponse(response));
    } catch (error) {
        resourceError.textContent = error.message;
        resourceError.hidden = false;
    } finally {
        resourceRefreshInProgress = false;
        refreshResourcesButton.disabled = false;
        refreshResourcesButton.textContent = "Update";
    }
}

function showBackupActionStatus(message, isError = false) {
    backupActionStatus.textContent = message;
    backupActionStatus.className = isError ? "is-error" : "is-success";
    backupActionStatus.hidden = false;
}

function setBackupActionsDisabled(disabled) {
    refreshBackupsButton.disabled = disabled;

    for (const button of backupList.querySelectorAll("button")) {
        button.disabled = disabled;
    }
}

async function requestBackupAction(backupName, action, confirmation = null) {
    const requestOptions = {
        method: "POST",
        headers: {
            Accept: "application/json",
        },
    };

    if (confirmation !== null) {
        requestOptions.headers["Content-Type"] = "application/json";
        requestOptions.body = JSON.stringify({ confirmation });
    }

    const encodedName = encodeURIComponent(backupName);
    const response = await fetch(
        `/api/admin/backups/${encodedName}/${action}`,
        requestOptions,
    );

    return readJsonResponse(response);
}

function createBackupRow(backup) {
    const row = document.createElement("article");
    row.className = "backup-row";

    const information = document.createElement("div");
    information.className = "backup-information";

    const name = document.createElement("h3");
    name.textContent = backup.name;

    const metadata = document.createElement("p");
    metadata.className = "backup-metadata";
    metadata.textContent = [
        formatBackupDate(backup.created_at || backup.modified_at),
        formatBytes(backup.size_bytes),
    ].join(" · ");

    const properties = document.createElement("div");
    properties.className = "backup-properties";

    const propertyLabels = [
        backup.checksum_available ? "SHA-256 available" : "SHA-256 missing",
        backup.uploads_included === true ? "Vaults included" : "No vaults",
        backup.message_encryption_key_included === true
            ? "Message key included"
            : "No message key",
    ];

    if (backup.manifest_invalid) {
        propertyLabels.push("Invalid manifest");
    }

    for (const labelText of propertyLabels) {
        const label = document.createElement("span");
        label.textContent = labelText;
        properties.append(label);
    }

    information.append(name, metadata, properties);

    const actions = document.createElement("div");
    actions.className = "backup-actions";

    const verifyButton = document.createElement("button");
    verifyButton.type = "button";
    verifyButton.textContent = "Verify";
    verifyButton.addEventListener("click", async () => {
        setBackupActionsDisabled(true);
        showBackupActionStatus(`Checking ${backup.name}...`);

        try {
            const payload = await requestBackupAction(backup.name, "verify");
            const shortChecksum = payload.backup.sha256.slice(0, 12);
            showBackupActionStatus(
                `Valid backup. SHA-256 starts with ${shortChecksum}.`,
            );
        } catch (error) {
            showBackupActionStatus(error.message, true);
        } finally {
            setBackupActionsDisabled(false);
        }
    });

    const restoreButton = document.createElement("button");
    restoreButton.type = "button";
    restoreButton.className = "danger-button";
    restoreButton.textContent = "Restore";
    restoreButton.addEventListener("click", async () => {
        const confirmation = window.prompt(
            "Restoring replaces the current data. " +
            "Type the exact name of the backup to continue:\n\n" +
            backup.name,
        );

        if (confirmation === null) {
            return;
        }

        if (confirmation !== backup.name) {
            showBackupActionStatus(
                "The name you typed does not match. Restoring was cancelled.",
                true,
            );
            return;
        }

        setBackupActionsDisabled(true);
        showBackupActionStatus(
            "Verifying the archive and creating the safety backup...",
        );

        try {
            const payload = await requestBackupAction(
                backup.name,
                "restore",
                confirmation,
            );
            showBackupActionStatus(
                `Restored successfully. Safety backup: ` +
                `${payload.safety_backup}. The server is reloading...`,
            );
            window.setTimeout(() => window.location.reload(), 3500);
        } catch (error) {
            showBackupActionStatus(error.message, true);
            setBackupActionsDisabled(false);
        }
    });

    actions.append(verifyButton, restoreButton);
    row.append(information, actions);

    return row;
}

async function loadBackups() {
    if (backupRefreshInProgress) {
        return;
    }

    backupRefreshInProgress = true;
    refreshBackupsButton.disabled = true;
    refreshBackupsButton.textContent = "Loading...";

    try {
        const response = await fetch("/api/admin/backups", {
            headers: {
                Accept: "application/json",
            },
            cache: "no-store",
        });
        const payload = await readJsonResponse(response);
        const backups = Array.isArray(payload.backups) ? payload.backups : [];

        backupList.replaceChildren(...backups.map(createBackupRow));
        backupListEmpty.hidden = backups.length !== 0;
    } catch (error) {
        backupList.replaceChildren();
        backupListEmpty.hidden = true;
        showBackupActionStatus(error.message, true);
    } finally {
        backupRefreshInProgress = false;
        refreshBackupsButton.disabled = false;
        refreshBackupsButton.textContent = "Refresh list";
    }
}

function showMigrationStatus(message, isError = false) {
    migrationActionStatus.textContent = message;
    migrationActionStatus.className = isError ? "is-error" : "is-success";
    migrationActionStatus.hidden = false;
}

function stageMigrationRestore(migration) {
    selectedMigrationName = migration.name;
    migrationRestoreName.textContent = migration.name;
    migrationRestoreConfirmation.value = "";
    migrationRestorePanel.hidden = false;
    migrationRestoreConfirmation.focus();
    migrationRestorePanel.scrollIntoView({ behavior: "smooth", block: "nearest" });
}

function createMigrationRow(migration) {
    const row = document.createElement("article");
    row.className = "backup-row";

    const information = document.createElement("div");
    information.className = "backup-information";
    const name = document.createElement("h3");
    name.textContent = migration.name;
    const metadata = document.createElement("p");
    metadata.className = "backup-metadata";
    metadata.textContent = [
        formatBackupDate(migration.created_at),
        formatBytes(migration.size_bytes),
        migration.sha256
            ? `SHA-256: ${migration.sha256.slice(0, 12)}…`
            : "Checksum missing",
    ].join(" · ");
    information.append(name, metadata);

    const actions = document.createElement("div");
    actions.className = "backup-actions";
    const encodedName = encodeURIComponent(migration.name);
    const download = document.createElement("a");
    download.className = "migration-download-link";
    download.href = `/api/admin/migrations/${encodedName}/download`;
    download.textContent = "Download";
    const checksum = document.createElement("a");
    checksum.className = "migration-download-link";
    checksum.href = `/api/admin/migrations/${encodedName}/checksum`;
    checksum.textContent = "SHA-256";
    const restore = document.createElement("button");
    restore.type = "button";
    restore.textContent = "Restore";
    restore.addEventListener("click", () => stageMigrationRestore(migration));
    actions.append(download, checksum, restore);
    row.append(information, actions);
    return row;
}

async function loadMigrations() {
    if (migrationRefreshInProgress) {
        return;
    }
    migrationRefreshInProgress = true;
    try {
        const response = await fetch("/api/admin/migrations", {
            headers: { Accept: "application/json" },
            cache: "no-store",
        });
        const payload = await readJsonResponse(response);
        const migrations = Array.isArray(payload.migrations)
            ? payload.migrations
            : [];
        migrationList.replaceChildren(...migrations.map(createMigrationRow));
        migrationListEmpty.hidden = migrations.length !== 0;
    } catch (error) {
        migrationList.replaceChildren();
        migrationListEmpty.hidden = true;
        showMigrationStatus(error.message, true);
    } finally {
        migrationRefreshInProgress = false;
    }
}

async function createMigration() {
    createMigrationButton.disabled = true;
    createMigrationButton.textContent = "Creating...";
    showMigrationStatus("Creating and verifying the portable archive...");

    try {
        const response = await fetch("/api/admin/migrations", {
            method: "POST",
            headers: {
                Accept: "application/json",
                "Content-Type": "application/json",
            },
            body: JSON.stringify({
                media: migrationIncludeMedia.checked,
                recordings: migrationIncludeRecordings.checked,
                models: migrationIncludeModels.checked,
            }),
        });
        const payload = await readJsonResponse(response);
        showMigrationStatus(
            `Archive ${payload.migration.name} was created and verified.`,
        );
        await loadMigrations();
    } catch (error) {
        showMigrationStatus(error.message, true);
    } finally {
        createMigrationButton.disabled = false;
        createMigrationButton.textContent = "Create archive";
    }
}

async function uploadMigration() {
    const archive = migrationImportFile.files[0];
    if (!archive) {
        showMigrationStatus("Select the portable archive first.", true);
        return;
    }

    const form = new FormData();
    form.append("archive", archive, archive.name);
    const checksum = migrationImportSha256.value.trim();
    if (checksum) {
        form.append("sha256", checksum);
    }

    uploadMigrationButton.disabled = true;
    uploadMigrationButton.textContent = "Loading...";
    showMigrationStatus(
        "The archive is being uploaded and fully verified. Do not close the page.",
    );
    try {
        const response = await fetch("/api/admin/migrations/imports", {
            method: "POST",
            headers: { Accept: "application/json" },
            body: form,
        });
        const payload = await readJsonResponse(response);
        showMigrationStatus(
            `Archive ${payload.migration.name} is valid. Confirm the restore below.`,
        );
        stageMigrationRestore(payload.migration);
        await loadMigrations();
    } catch (error) {
        showMigrationStatus(error.message, true);
    } finally {
        uploadMigrationButton.disabled = false;
        uploadMigrationButton.textContent = "Upload and verify";
    }
}

async function restoreMigration() {
    if (!selectedMigrationName) {
        showMigrationStatus("Choose the archive to restore first.", true);
        return;
    }
    const confirmation = migrationRestoreConfirmation.value.trim();
    if (confirmation !== selectedMigrationName) {
        showMigrationStatus("The name you typed does not match the archive exactly.", true);
        migrationRestoreConfirmation.focus();
        return;
    }
    if (!window.confirm(
        "The data on this phone will be replaced. The safety backup is created automatically. Continue?",
    )) {
        return;
    }

    restoreMigrationButton.disabled = true;
    restoreMigrationButton.textContent = "Restoring...";
    showMigrationStatus(
        "Creating the safety backup and restoring the data. Do not close the page.",
    );
    try {
        const encodedName = encodeURIComponent(selectedMigrationName);
        const response = await fetch(
            `/api/admin/migrations/${encodedName}/restore`,
            {
                method: "POST",
                headers: {
                    Accept: "application/json",
                    "Content-Type": "application/json",
                },
                body: JSON.stringify({ confirmation }),
            },
        );
        await readJsonResponse(response);
        showMigrationStatus(
            "Restoring is complete. The server is restarting; the page will reconnect automatically.",
        );
        window.setTimeout(() => {
            window.location.assign("/");
        }, 6000);
    } catch (error) {
        showMigrationStatus(error.message, true);
        restoreMigrationButton.disabled = false;
        restoreMigrationButton.textContent = "Restore on this phone";
    }
}

function showAlertsMessage(message, isError = false) {
    alertsMessage.textContent = message;
    alertsMessage.className = isError ? "is-error" : "";
    alertsMessage.hidden = false;
}

function formatAlertDate(value) {
    const date = new Date(value);

    if (Number.isNaN(date.getTime())) {
        return "Unknown date";
    }

    return date.toLocaleString("en-GB", {
        dateStyle: "short",
        timeStyle: "medium",
    });
}

function createAlertRow(alert, active = false) {
    const row = document.createElement("article");
    const severity = alert.severity || "info";
    row.className = `alert-row is-${severity}`;

    const indicator = document.createElement("span");
    indicator.className = "alert-row-indicator";

    const information = document.createElement("div");
    const title = document.createElement("h4");
    const message = document.createElement("p");
    title.textContent = alert.title || "Alert";
    message.textContent = alert.message || "—";
    information.append(title, message);

    const time = document.createElement("time");
    time.dateTime = active ? alert.first_seen_at : alert.created_at;
    time.textContent = active
        ? `Active since ${formatAlertDate(alert.first_seen_at)}`
        : formatAlertDate(alert.created_at);

    row.append(indicator, information, time);
    return row;
}

function renderAlertSettings(settings) {
    alertsEnabled.checked = Boolean(settings.enabled);
    alertServer.checked = Boolean(settings.alert_server);
    alertCharger.checked = Boolean(settings.alert_charger);
    alertBattery.checked = Boolean(settings.alert_battery);
    alertThermal.checked = Boolean(settings.alert_thermal);
    alertStorage.checked = Boolean(settings.alert_storage);
    alertServices.checked = Boolean(settings.alert_services);
    alertBatteryThreshold.value = settings.battery_low_percent;
    alertStorageThreshold.value = settings.storage_warning_percent;
    alertThermalThreshold.value = settings.thermal_warning_c;
    alertCooldown.value = String(settings.cooldown_minutes);
}

function renderAlerts(payload) {
    const activeAlerts = Array.isArray(payload.active_alerts)
        ? payload.active_alerts
        : [];
    const history = Array.isArray(payload.alerts) ? payload.alerts : [];

    renderAlertSettings(payload.settings || {});
    activeAlertList.replaceChildren(
        ...activeAlerts.map((alert) => createAlertRow(alert, true)),
    );
    alertHistoryList.replaceChildren(
        ...[...history].reverse().map((alert) => createAlertRow(alert)),
    );
    activeAlertCount.textContent = activeAlerts.length === 1
        ? "1 problem"
        : `${activeAlerts.length} problems`;
    activeAlertEmpty.hidden = activeAlerts.length !== 0;
    alertHistoryEmpty.hidden = history.length !== 0;
}

async function loadAlerts() {
    if (alertsRefreshInProgress) {
        return;
    }

    alertsRefreshInProgress = true;

    try {
        const response = await fetch("/api/system/alerts?limit=100", {
            headers: { Accept: "application/json" },
            cache: "no-store",
        });
        renderAlerts(await readJsonResponse(response));
    } catch (error) {
        showAlertsMessage(error.message, true);
    } finally {
        alertsRefreshInProgress = false;
    }
}

const honeypotPanel = document.querySelector("#honeypot-panel");

function createHoneypotRow(event) {
    const details = [
        event.username ? `username “${event.username}”` : "",
        event.agent,
    ].filter(Boolean).join(" · ");
    return createAlertRow({
        severity: event.kind === "canary" ? "critical" : "warning",
        title: event.kind === "canary"
            ? `${event.ip} · decoy credentials used`
            : `${event.ip} · ${event.method} ${event.target}`,
        message: details || event.kind,
        created_at: event.created_at,
    });
}

async function loadHoneypot() {
    try {
        const response = await fetch("/api/system/honeypot", {
            headers: { Accept: "application/json" },
            cache: "no-store",
        });
        if (!response.ok) {
            return;
        }
        const data = await response.json();
        if (!data.enabled) {
            return;
        }
        document.querySelector("#honeypot-day").textContent = data.last_24_hours;
        document.querySelector("#honeypot-week").textContent = data.last_7_days;
        document.querySelector("#honeypot-addresses").textContent = data.addresses_7_days;
        document.querySelector("#honeypot-sources").textContent = data.sources.length
            ? `Most active: ${data.sources.map((s) => `${s.ip} (${s.count})`).join(", ")}`
            : "Nobody has touched the decoys. That is good news.";
        document.querySelector("#honeypot-events").replaceChildren(
            ...data.events.map(createHoneypotRow),
        );
        honeypotPanel.hidden = false;
    } catch (error) {
        console.error("Honeypot:", error);
    }
}

const quakePanel = document.querySelector("#quake-panel");

function createQuakeRow(quake) {
    return createAlertRow({
        severity: quake.alert ? "critical" : "info",
        title: `M ${quake.magnitude.toFixed(1)} · ${quake.region}`,
        message: `${Math.round(quake.depth_km)} km deep · ${quake.latitude.toFixed(2)}, ${quake.longitude.toFixed(2)}`,
        created_at: quake.time,
    });
}

async function loadEarthquakes() {
    try {
        const response = await fetch("/api/system/earthquakes", {
            headers: { Accept: "application/json" },
            cache: "no-store",
        });
        if (!response.ok) {
            return;
        }
        const data = await response.json();
        if (!data.enabled) {
            return;
        }
        const magnitudes = data.earthquakes.map((quake) => quake.magnitude);
        document.querySelector("#quake-limit").textContent = data.alert_from;
        document.querySelector("#quake-count").textContent = data.updated_at ? magnitudes.length : "—";
        document.querySelector("#quake-strongest").textContent = magnitudes.length
            ? `M ${Math.max(...magnitudes).toFixed(1)}`
            : "—";
        document.querySelector("#quake-updated").textContent = data.updated_at
            ? new Date(data.updated_at).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })
            : "no connection";
        document.querySelector("#quake-events").replaceChildren(
            ...data.earthquakes.slice(0, 30).map(createQuakeRow),
        );
        quakePanel.hidden = false;
    } catch (error) {
        console.error("Earthquakes:", error);
    }
}

async function saveAlertSettings(event) {
    event.preventDefault();
    const button = alertSettingsForm.querySelector("button[type='submit']");
    button.disabled = true;
    alertsMessage.hidden = true;

    try {
        const response = await fetch("/api/system/alerts/settings", {
            method: "POST",
            headers: {
                Accept: "application/json",
                "Content-Type": "application/json",
            },
            body: JSON.stringify({
                enabled: alertsEnabled.checked,
                alert_server: alertServer.checked,
                alert_charger: alertCharger.checked,
                alert_battery: alertBattery.checked,
                alert_thermal: alertThermal.checked,
                alert_storage: alertStorage.checked,
                alert_services: alertServices.checked,
                battery_low_percent: Number(alertBatteryThreshold.value),
                storage_warning_percent: Number(alertStorageThreshold.value),
                thermal_warning_c: Number(alertThermalThreshold.value),
                cooldown_minutes: Number(alertCooldown.value),
            }),
        });
        const payload = await readJsonResponse(response);
        renderAlertSettings(payload.settings);
        showAlertsMessage(payload.message);
    } catch (error) {
        showAlertsMessage(error.message, true);
    } finally {
        button.disabled = false;
    }
}

async function runAlertCheck() {
    checkAlertsButton.disabled = true;
    checkAlertsButton.textContent = "Checking...";
    alertsMessage.hidden = true;

    try {
        const response = await fetch("/api/system/alerts/check", {
            method: "POST",
            headers: { Accept: "application/json" },
        });
        const payload = await readJsonResponse(response);
        showAlertsMessage(
            `Check complete: ${payload.active_alerts.length} active problems.`,
        );
        await loadAlerts();
    } catch (error) {
        showAlertsMessage(error.message, true);
    } finally {
        checkAlertsButton.disabled = false;
        checkAlertsButton.textContent = "Check now";
    }
}

async function sendTestAlert() {
    testAlertButton.disabled = true;
    alertsMessage.hidden = true;

    try {
        const response = await fetch("/api/system/alerts/test", {
            method: "POST",
            headers: { Accept: "application/json" },
        });
        await readJsonResponse(response);
        showAlertsMessage("The test alert was created.");
        await loadAlerts();
    } catch (error) {
        showAlertsMessage(error.message, true);
    } finally {
        testAlertButton.disabled = false;
    }
}

refreshButton.addEventListener("click", loadSystemStatus);
refreshBackupsButton.addEventListener("click", loadBackups);
createMigrationButton.addEventListener("click", createMigration);
uploadMigrationButton.addEventListener("click", uploadMigration);
restoreMigrationButton.addEventListener("click", restoreMigration);
refreshResourcesButton.addEventListener("click", loadResources);
refreshPowerButton.addEventListener("click", loadPowerCenter);
processSort.addEventListener("change", renderProcesses);
thermalPolicyForm.addEventListener("submit", saveThermalPolicy);
applyChargeLimitButton.addEventListener("click", applyChargeLimit);
historyHours.addEventListener("change", loadPowerCenter);
alertSettingsForm.addEventListener("submit", saveAlertSettings);
checkAlertsButton.addEventListener("click", runAlertCheck);
testAlertButton.addEventListener("click", sendTestAlert);

refreshTimer = window.setInterval(() => {
    if (document.visibilityState === "visible") {
        loadSystemStatus();
    }
}, refreshIntervalMilliseconds);

window.setInterval(() => {
    if (document.visibilityState === "visible") {
        loadHoneypot();
        loadEarthquakes();
    }
}, 60_000);

window.addEventListener("pagehide", () => {
    window.clearInterval(refreshTimer);
    window.clearInterval(resourceRefreshTimer);
});

loadSystemStatus();
loadBackups();
loadMigrations();
loadResources();
loadPowerCenter();
loadAlerts();
loadHoneypot();
loadEarthquakes();
