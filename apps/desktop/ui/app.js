const invoke = window.__TAURI__?.core?.invoke;

const els = {
  powerBtn: document.getElementById("power-btn"),
  powerTitle: document.getElementById("power-title"),
  powerHint: document.getElementById("power-hint"),
  latencyBadge: document.getElementById("latency-badge"),
  latencyText: document.getElementById("latency-text"),
  inBar: document.getElementById("in-bar"),
  inPeak: document.getElementById("in-peak"),
  inDb: document.getElementById("in-db"),
  outBar: document.getElementById("out-bar"),
  outPeak: document.getElementById("out-peak"),
  outDb: document.getElementById("out-db"),
  streamMeta: document.getElementById("stream-meta"),
  clipLed: document.getElementById("clip-led"),
  advisory: document.getElementById("advisory"),
  polishCheckbox: document.getElementById("polish-checkbox"),
  presetButtons: Array.from(document.querySelectorAll(".preset-pad")),
  voiceGain: document.getElementById("voice-gain"),
  voiceGainVal: document.getElementById("voice-gain-val"),
  reverbMix: document.getElementById("reverb-mix"),
  reverbMixVal: document.getElementById("reverb-mix-val"),
  gateThresh: document.getElementById("gate-thresh"),
  gateThreshVal: document.getElementById("gate-thresh-val"),
  inputSelect: document.getElementById("input-select"),
  outputSelect: document.getElementById("output-select"),
  refreshBtn: document.getElementById("refresh-devices"),
};

const state = {
  running: false,
  devices: { inputs: [], outputs: [] },
  status: null,
  params: null,
  inHold: 0,
  outHold: 0,
  clipTimer: null,
  busy: false,
};

function dbToPercent(db) {
  const clamped = Math.max(-60, Math.min(0, db));
  return ((clamped + 60) / 60) * 100;
}

function updateRangeFill(input) {
  const min = Number(input.min);
  const max = Number(input.max);
  const val = Number(input.value);
  const pct = ((val - min) / (max - min)) * 100;
  input.style.setProperty("--pct", `${Math.max(0, Math.min(100, pct))}%`);
}

function showAdvisory(message, kind = "warn") {
  if (!message) {
    els.advisory.hidden = true;
    els.advisory.textContent = "";
    return;
  }
  els.advisory.hidden = false;
  els.advisory.dataset.kind = kind;
  els.advisory.textContent = message;
}

function updateContextualAdvisory() {
  if (state.status?.lastError) {
    showAdvisory(state.status.lastError, "error");
    return;
  }
  const outName = els.outputSelect.value;
  const outDev = state.devices.outputs.find((d) => d.name === outName);
  const inName = els.inputSelect.value;
  const inDev = state.devices.inputs.find((d) => d.name === inName);

  if (outDev?.likelyBluetooth || inDev?.likelyBluetooth) {
    showAdvisory(
      "Bluetooth audio adds noticeable wireless delay. Wired or 2.4 GHz headphones feel much tighter for singing.",
      "warn"
    );
    return;
  }
  if (outDev?.likelySpeakers) {
    showAdvisory(
      "Output looks like speakers. Use headphones when monitoring so your microphone does not feed back.",
      "warn"
    );
    return;
  }
  showAdvisory("");
}

function renderParams(params) {
  state.params = { ...params };
  els.voiceGain.value = String(params.voiceGainDb);
  els.voiceGainVal.textContent = `${params.voiceGainDb >= 0 ? "+" : ""}${params.voiceGainDb.toFixed(1)} dB`;
  updateRangeFill(els.voiceGain);

  const reverbPct = Math.round(params.reverbMix * 100);
  els.reverbMix.value = String(reverbPct);
  els.reverbMixVal.textContent = `${reverbPct}%`;
  updateRangeFill(els.reverbMix);

  const gateVal = Math.round(params.gateThresholdDb);
  els.gateThresh.value = String(gateVal);
  els.gateThreshVal.textContent = gateVal <= -64 ? "Off" : `${gateVal} dB`;
  updateRangeFill(els.gateThresh);

  els.polishCheckbox.checked = Boolean(params.polishEnabled);

  for (const btn of els.presetButtons) {
    btn.setAttribute("aria-pressed", String(btn.dataset.preset === params.preset));
  }
}

function renderStatus(status) {
  state.status = status;
  state.running = Boolean(status?.running);
  els.powerBtn.setAttribute("aria-pressed", String(state.running));

  if (state.running) {
    els.powerTitle.textContent = "Monitoring live";
    els.powerHint.textContent = "Press Space or click to mute your vocal path";
    const inKhz = (status.inputSampleRate / 1000).toFixed(1).replace(/\.0$/, "");
    const outKhz = (status.outputSampleRate / 1000).toFixed(1).replace(/\.0$/, "");
    els.streamMeta.textContent =
      inKhz === outKhz ? `Live · ${outKhz} kHz` : `Live · ${inKhz} → ${outKhz} kHz`;
  } else {
    els.powerTitle.textContent = "Start monitoring";
    els.powerHint.textContent = "Press Space or click to hear your voice";
    els.latencyBadge.dataset.state = status?.lastError ? "error" : "idle";
    els.latencyText.textContent = status?.lastError ? "Stream error" : "Standby";
    els.streamMeta.textContent = "Standby · Ready";
    resetMeters();
  }

  updateContextualAdvisory();
}

function renderDevices(inventory) {
  state.devices = inventory;
  const prevIn = els.inputSelect.value;
  const prevOut = els.outputSelect.value;

  populateSelect(els.inputSelect, inventory.inputs, prevIn, "No microphone found");
  populateSelect(els.outputSelect, inventory.outputs, prevOut, "No headphones found");
  updateContextualAdvisory();
}

function populateSelect(selectEl, items, previousValue, emptyLabel) {
  selectEl.innerHTML = "";
  if (!items.length) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = emptyLabel;
    selectEl.appendChild(opt);
    selectEl.disabled = true;
    return;
  }

  selectEl.disabled = false;
  for (const dev of items) {
    const opt = document.createElement("option");
    opt.value = dev.name;
    opt.textContent = dev.isDefault ? `${dev.name} (Default)` : dev.name;
    selectEl.appendChild(opt);
  }

  if (previousValue && items.some((d) => d.name === previousValue)) {
    selectEl.value = previousValue;
  } else {
    const def = items.find((d) => d.isDefault) || items[0];
    selectEl.value = def.name;
  }
}

function resetMeters() {
  state.inHold = 0;
  state.outHold = 0;
  els.inBar.style.width = "0%";
  els.outBar.style.width = "0%";
  els.inPeak.style.opacity = "0";
  els.outPeak.style.opacity = "0";
  els.inDb.textContent = "-60 dB";
  els.outDb.textContent = "-60 dB";
  els.clipLed.dataset.hot = "false";
}

async function pushParams() {
  if (!invoke || !state.params) return;
  try {
    await invoke("update_params", { params: state.params });
  } catch (err) {
    showAdvisory(String(err), "error");
  }
}

async function startOrRestart() {
  if (!invoke || state.busy) return;
  state.busy = true;
  try {
    const status = await invoke("start_monitoring", {
      inputDevice: els.inputSelect.value || null,
      outputDevice: els.outputSelect.value || null,
    });
    renderStatus(status);
  } catch (err) {
    renderStatus({ ...(state.status || {}), running: false, lastError: String(err) });
  } finally {
    state.busy = false;
  }
}

async function stopMonitoring() {
  if (!invoke || state.busy) return;
  state.busy = true;
  try {
    const status = await invoke("stop_monitoring");
    renderStatus(status);
  } catch (err) {
    showAdvisory(String(err), "error");
  } finally {
    state.busy = false;
  }
}

async function toggleMonitoring() {
  if (state.running) {
    await stopMonitoring();
  } else {
    await startOrRestart();
  }
}

async function pollMeters() {
  if (!invoke || !state.running) return;
  try {
    const m = await invoke("get_meters");
    if (!m.running) return;

    const inPct = dbToPercent(m.inputDb);
    const outPct = dbToPercent(m.outputDb);
    state.inHold = Math.max(inPct, state.inHold - 1.6);
    state.outHold = Math.max(outPct, state.outHold - 1.6);

    els.inBar.style.width = `${inPct.toFixed(1)}%`;
    els.outBar.style.width = `${outPct.toFixed(1)}%`;

    els.inPeak.style.left = `${Math.min(99, state.inHold).toFixed(1)}%`;
    els.inPeak.style.opacity = state.inHold > 2 ? "0.9" : "0";

    els.outPeak.style.left = `${Math.min(99, state.outHold).toFixed(1)}%`;
    els.outPeak.style.opacity = state.outHold > 2 ? "0.9" : "0";

    els.inDb.textContent = m.inputDb <= -59.5 ? "-∞ dB" : `${Math.round(m.inputDb)} dB`;
    els.outDb.textContent = m.outputDb <= -59.5 ? "-∞ dB" : `${Math.round(m.outputDb)} dB`;

    if (m.latencyMs > 0.1) {
      const ms = m.latencyMs.toFixed(1);
      els.latencyText.textContent = `${ms} ms`;
      const warn = m.latencyMs > 28 || state.status?.likelyBluetooth;
      els.latencyBadge.dataset.state = warn ? "warn" : "good";
    }

    if (m.clipped) {
      els.clipLed.dataset.hot = "true";
      clearTimeout(state.clipTimer);
      state.clipTimer = setTimeout(() => {
        els.clipLed.dataset.hot = "false";
      }, 650);
    }
  } catch {
    // Ignore transient poll errors while toggling streams.
  }
}

function wireEvents() {
  els.powerBtn.addEventListener("click", () => {
    toggleMonitoring();
  });

  for (const btn of els.presetButtons) {
    btn.addEventListener("click", async () => {
      if (!invoke) return;
      const next = await invoke("apply_preset", { preset: btn.dataset.preset });
      renderParams(next);
    });
  }

  els.voiceGain.addEventListener("input", () => {
    if (!state.params) return;
    state.params.voiceGainDb = Number(els.voiceGain.value);
    els.voiceGainVal.textContent = `${state.params.voiceGainDb >= 0 ? "+" : ""}${state.params.voiceGainDb.toFixed(1)} dB`;
    updateRangeFill(els.voiceGain);
    pushParams();
  });

  els.reverbMix.addEventListener("input", () => {
    if (!state.params) return;
    const pct = Number(els.reverbMix.value);
    state.params.reverbMix = pct / 100;
    els.reverbMixVal.textContent = `${pct}%`;
    updateRangeFill(els.reverbMix);
    pushParams();
  });

  els.gateThresh.addEventListener("input", () => {
    if (!state.params) return;
    const val = Number(els.gateThresh.value);
    state.params.gateThresholdDb = val;
    els.gateThreshVal.textContent = val <= -64 ? "Off" : `${val} dB`;
    updateRangeFill(els.gateThresh);
    pushParams();
  });

  els.polishCheckbox.addEventListener("change", () => {
    if (!state.params) return;
    state.params.polishEnabled = els.polishCheckbox.checked;
    pushParams();
  });

  const handleDeviceChange = async () => {
    updateContextualAdvisory();
    if (state.running) {
      await startOrRestart();
    }
  };

  els.inputSelect.addEventListener("change", handleDeviceChange);
  els.outputSelect.addEventListener("change", handleDeviceChange);

  els.refreshBtn.addEventListener("click", async () => {
    if (!invoke) return;
    try {
      const devices = await invoke("list_devices");
      renderDevices(devices);
    } catch (err) {
      showAdvisory(String(err), "error");
    }
  });

  window.addEventListener("keydown", (ev) => {
    if (ev.code !== "Space" || ev.repeat) return;
    const tag = document.activeElement?.tagName;
    if (tag === "SELECT" || tag === "INPUT" || tag === "BUTTON") return;
    ev.preventDefault();
    toggleMonitoring();
  });
}

async function init() {
  wireEvents();
  if (!invoke) {
    showAdvisory("Desktop bridge unavailable (run inside Singalong desktop app).", "error");
    return;
  }

  try {
    const boot = await invoke("get_bootstrap");
    renderDevices(boot.devices);
    renderParams(boot.params);
    renderStatus(boot.status);
  } catch (err) {
    showAdvisory(`Failed to initialize audio engine: ${err}`, "error");
  }

  setInterval(pollMeters, 33);
}

init();
