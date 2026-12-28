// Fabricate desktop UI. ES module loaded by index.html; all data shaping
// goes through the pure helpers in lib.js. No timers, no network: the only
// I/O is the Tauri invoke bridge, driven by user actions.

import {
  projectBadge,
  floorModel,
  reviewQueue,
  ciModel,
  mergeTrainModel,
  graphModel,
  diffPreview,
  pluginRows,
  probeModel,
  checkModel,
  onboardModel,
  readStoredTheme,
  nextTheme,
  writeStoredTheme,
  modalModel,
  validateModal,
  addProjectModal,
  openTicketModal,
  addPluginModal,
  addRemoteModal,
  statusRepoUrl,
  configFormModel,
  configFormChanges,
  isGithubUrl,
  remoteHostModel,
  routeCommand,
  resetProjectScopedState,
  remoteDraftWarning,
  validateRemoteDraft,
  remoteEnvVarFieldModel,
  remoteEnvSetupGuide,
  remoteEnvVarNameErrors,
  remoteTestErrorHint,
  networkProbeModel,
  parseSseFrames,
  reduceSseEvent,
  reconnectState,
  streamTarget,
  SSE_RECONNECT_CAP_MS,
} from "./lib.js";

const SVG_NS = "http://www.w3.org/2000/svg";
const invoke = window.__TAURI__?.core?.invoke;

const state = {
  registryPath: null,
  projects: null,
  activeProject: null, // null = the registry's selected project
  remotes: null, // one gui_list_remotes result
  activeRemote: null, // null = the local daemon
  remoteStatus: null, // last gui_test_remote outcome for the active remote
  view: "floor",
  status: null,
  graph: null,
  graphLevel: "crate",
  config: null,
  plugins: null,
  review: null, // {ticket, kind, brief, shareable, note, result, loaded}
  configEdits: {}, // field key -> raw edited value
  wizard: { probe: null, onboard: null, onboarded: false, check: null, networkProbe: null },
};

// ---------------------------------------------------------------------------
// DOM helpers (textContent only; no innerHTML of data)
// ---------------------------------------------------------------------------

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") node.className = v;
    else if (k === "value") node.value = v;
    else if (k === "checked") node.checked = !!v;
    else if (k === "disabled") node.disabled = !!v;
    else if (k.startsWith("on") && typeof v === "function")
      node.addEventListener(k.slice(2), v);
    else if (v !== null && v !== undefined && v !== false)
      node.setAttribute(k, String(v));
  }
  for (const c of children) {
    if (c === null || c === undefined || c === false) continue;
    node.append(c.nodeType ? c : document.createTextNode(String(c)));
  }
  return node;
}

function svgEl(tag, attrs = {}, ...children) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== null && v !== undefined) node.setAttribute(k, String(v));
  }
  for (const c of children) {
    if (c === null || c === undefined) continue;
    node.append(c.nodeType ? c : document.createTextNode(String(c)));
  }
  return node;
}

// ---------------------------------------------------------------------------
// invoke wrapper
// ---------------------------------------------------------------------------

async function call(cmd, args) {
  if (!invoke) return null;
  const routed = routeCommand(state.activeRemote, cmd, args);
  try {
    return await invoke(routed.cmd, routed.args);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (state.activeRemote && routed.cmd === "gui_remote_call") {
      state.remoteStatus = { ok: false, error: msg };
      renderHostBar();
    }
    showError(msg);
    return null;
  }
}

function showError(message) {
  document.getElementById("error-text").textContent = message;
  document.getElementById("error-banner").classList.remove("hidden");
}

// ---------------------------------------------------------------------------
// theme
// ---------------------------------------------------------------------------

function safeStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

function applyTheme(theme) {
  document.documentElement.dataset.theme = theme;
  const btn = document.getElementById("theme-toggle");
  if (btn) btn.textContent = theme === "dark" ? "Light" : "Dark";
}

// ---------------------------------------------------------------------------
// external links
// ---------------------------------------------------------------------------

function extLink(href, text) {
  const github = isGithubUrl(href);
  const a = el(
    "a",
    {
      href,
      class: "ext-link" + (github ? " github-link" : ""),
      target: "_blank",
      rel: "noopener noreferrer",
    },
    text,
  );
  a.addEventListener("click", (e) => {
    e.stopPropagation();
    if (invoke && github) {
      // Inside Tauri the webview cannot open a new tab; hand the
      // validated URL to the OS instead.
      e.preventDefault();
      call("gui_open_external_url", { url: href });
    }
  });
  return a;
}

// ---------------------------------------------------------------------------
// modal (one controller for every user-input flow)
// ---------------------------------------------------------------------------

let modalState = null; // {model, onSubmit, controls, fieldErrors}

function openModal(input, onSubmit) {
  const model = modalModel(input);
  const overlay = document.getElementById("modal-overlay");
  const fieldsWrap = document.getElementById("modal-fields");
  const errorLine = document.getElementById("modal-error");
  // Extras appended by a previous flow (the remote-draft warning box
  // and test row) are removed so other modals stay clean.
  const form = document.getElementById("modal-form");
  for (const extra of form.querySelectorAll(".modal-extra")) extra.remove();
  document.getElementById("modal-title").textContent = model.title;
  document.getElementById("modal-submit").textContent = model.submitLabel;
  document.getElementById("modal-cancel").textContent = model.cancelLabel;
  errorLine.textContent = "";
  errorLine.classList.add("hidden");

  fieldsWrap.replaceChildren();
  const controls = new Map();
  const fieldErrors = new Map();
  for (const f of model.fields) {
    let control;
    if (f.type === "select") {
      control = el("select", { name: f.name });
      const opts =
        f.options && f.options.length > 0
          ? f.options.slice()
          : f.value !== "" && f.value !== null
            ? [{ value: String(f.value), label: String(f.value) }]
            : [];
      for (const o of opts) control.append(el("option", { value: o.value }, o.label));
      control.value = f.value === null || f.value === undefined ? "" : String(f.value);
    } else if (f.type === "checkbox") {
      control = el("input", {
        type: "checkbox",
        name: f.name,
        checked: f.value === true,
      });
    } else if (f.type === "textarea") {
      control = el("textarea", {
        name: f.name,
        placeholder: f.placeholder || null,
        rows: "3",
      });
      control.value = f.value === null || f.value === undefined ? "" : String(f.value);
    } else {
      control = el("input", {
        type: "text",
        name: f.name,
        placeholder: f.placeholder || null,
      });
      control.value = f.value === null || f.value === undefined ? "" : String(f.value);
    }
    controls.set(f.name, control);

    const err = el("span", { class: "field-error hidden" });
    fieldErrors.set(f.name, err);
    const label = el("label", { class: "field" }, f.label, control);
    if (f.hint) label.append(el("span", { class: "field-hint" }, f.hint));
    label.append(err);
    fieldsWrap.append(label);
  }

  modalState = { model, onSubmit, controls, fieldErrors };
  overlay.classList.remove("hidden");
  document.addEventListener("keydown", onModalKey);
  const first = fieldsWrap.querySelector("input, select, textarea");
  if (first) first.focus();
}

function onModalKey(e) {
  if (e.key === "Escape") closeModal();
}

function closeModal() {
  document.getElementById("modal-overlay").classList.add("hidden");
  document.removeEventListener("keydown", onModalKey);
  modalState = null;
}

function showFieldErrors(errors) {
  if (!modalState) return;
  for (const [name, span] of modalState.fieldErrors) {
    const msg = errors[name];
    span.textContent = msg ?? "";
    span.classList.toggle("hidden", msg === undefined);
  }
}

function showSubmitError(message) {
  const line = document.getElementById("modal-error");
  line.textContent = message;
  line.classList.remove("hidden");
}

async function submitModal(e) {
  e.preventDefault();
  if (!modalState) return;
  const { model, onSubmit, controls } = modalState;
  const values = {};
  for (const [name, c] of controls) {
    values[name] = c.type === "checkbox" ? c.checked : c.value;
  }
  const v = validateModal(model, values);
  showFieldErrors(v.errors);
  if (!v.ok) return;
  try {
    const err = await onSubmit(v.values);
    if (typeof err === "string") {
      showSubmitError(err);
      return;
    }
  } catch (err) {
    showSubmitError(err instanceof Error ? err.message : String(err));
    return;
  }
  closeModal();
}

// ---------------------------------------------------------------------------
// user-input flows (all through the one modal)
// ---------------------------------------------------------------------------

function openAddProjectModal() {
  openModal(addProjectModal(), async (v) => {
    const res = await call("gui_add_project", { name: v.name, config: v.config });
    if (res === null) return "Could not add the project — see the error banner.";
    await loadProjects();
  });
}

function openTicketFlow() {
  openModal(openTicketModal(), async (v) => {
    const res = await call("gui_open_ticket", {
      project: state.activeProject,
      ticket: v.ticket,
      base: v.base || null,
    });
    if (res === null) return "Could not open the ticket — see the error banner.";
    await loadStatus();
    renderFloor();
  });
}

function openAddPluginModal() {
  openModal(addPluginModal(), async (v) => {
    const res = await call("gui_add_plugin", {
      project: state.activeProject,
      name: v.name,
      kind: v.kind,
      source: v.source,
      version: v.version || null,
      enabled: v.enabled,
      dryRun: false,
    });
    if (res === null) return "Could not add the plugin — see the error banner.";
    const plugins = await call("gui_list_plugins", { project: state.activeProject });
    if (plugins !== null) {
      state.plugins = plugins;
      renderPlugins();
    }
  });
}

function openAddRemoteModal() {
  openModal(addRemoteModal(), async (v) => {
    const check = validateRemoteDraft(v);
    if (!check.ok) {
      showFieldErrors(check.errors);
      return Object.values(check.errors)[0];
    }
    const { name, url, auth_mode, token_env, basic_user_env } = check.values;
    const res = await call("gui_add_remote", {
      name,
      url,
      tokenEnv: token_env || "",
      authMode: auth_mode,
      // The backend rejects basic_user_env for bearer/none modes.
      basicUserEnv: auth_mode === "basic" ? basic_user_env || null : null,
    });
    if (res === null) return "Could not add the remote — see the error banner.";
    await loadRemotes();
  });
  wireRemoteDraftModal();
}

/** The ? badge tip for the basic_user_env field (token_env's tip is mode-driven). */
const BASIC_USER_ENV_TIP =
  "The name of a shell environment variable that holds the HTTP Basic username. The password goes in the variable above. Only the names are saved in remotes.toml.";

/**
 * Put a ? help badge (the .help-tip mechanism from the config form)
 * next to a modal field's label text. Returns the badge so the caller
 * can update its data-tip later; null when the label has no text node.
 */
function attachHelpTip(label, tip) {
  if (!label || !label.firstChild || label.firstChild.nodeType !== Node.TEXT_NODE) {
    return null;
  }
  const row = el("span", { class: "field-label-row" });
  const textNode = label.firstChild;
  // Insert the row into the label before moving the text node into it;
  // appending the text node first would detach it and make the later
  // replaceChild throw a NotFoundError DOMException.
  label.insertBefore(row, textNode);
  row.append(textNode);
  const badge = el("span", { class: "help-tip", tabindex: "0", "data-tip": tip }, "?");
  row.append(badge);
  return badge;
}

/** Replace a modal field's label text, keeping the control and error span in place. */
function setFieldLabelText(label, text) {
  if (!label) return;
  const row = label.querySelector(".field-label-row");
  const target =
    row && row.firstChild && row.firstChild.nodeType === Node.TEXT_NODE
      ? row.firstChild
      : label.firstChild && label.firstChild.nodeType === Node.TEXT_NODE
        ? label.firstChild
        : null;
  if (target) target.nodeValue = text;
}

/**
 * The Add-remote extras: the live public-endpoint warning, the
 * auth-mode-dependent field visibility and labels, the "How to set
 * this up" env var guide, and the inline "Test connection" button with
 * its result line. The extras carry the "modal-extra" class so
 * openModal removes them for other flows.
 */
function wireRemoteDraftModal() {
  if (!modalState) return;
  const { controls, fieldErrors } = modalState;
  const authSel = controls.get("auth_mode");
  if (!authSel) return;
  const tokenField = controls.get("token_env")?.closest("label");
  const basicField = controls.get("basic_user_env")?.closest("label");

  const warningBox = el("div", {
    id: "remote-draft-warning",
    class: "modal-warning modal-extra hidden",
  });
  const testBtn = el(
    "button",
    { id: "modal-test-remote", class: "btn btn-sm modal-extra", type: "button" },
    "Test connection",
  );
  const resultBox = el("div", {
    id: "remote-test-result",
    class: "modal-test-result modal-extra hidden",
  });
  const testRow = el("div", { class: "modal-test-row modal-extra" }, testBtn, resultBox);
  const guideBox = el("div", {
    id: "remote-env-guide",
    class: "remote-env-guide modal-extra",
  });

  const tokenTip = attachHelpTip(tokenField, remoteEnvVarFieldModel(authSel.value).tip);
  attachHelpTip(basicField, BASIC_USER_ENV_TIP);

  const readValues = () => {
    const out = {};
    for (const [name, c] of controls) {
      out[name] = c.type === "checkbox" ? c.checked : c.value;
    }
    return out;
  };

  const updateWarning = () => {
    const warning = remoteDraftWarning(readValues());
    warningBox.textContent = warning;
    warningBox.classList.toggle("hidden", warning === "");
  };

  const renderGuide = () => {
    const guide = remoteEnvSetupGuide(readValues());
    guideBox.replaceChildren();
    if (!guide) {
      guideBox.classList.add("hidden");
      return;
    }
    guideBox.classList.remove("hidden");
    guideBox.append(
      el("div", { class: "remote-env-guide-title" }, guide.title),
      el("div", {}, "Step 1: ", guide.steps[0]),
      el("pre", { class: "remote-env-cmd" }, guide.commands.join("\n")),
      el("div", { class: "remote-env-note" }, guide.note),
      el("div", {}, "Step 2: ", guide.steps[1]),
    );
  };

  const syncAuthFields = () => {
    const mode = authSel.value;
    const fm = remoteEnvVarFieldModel(mode);
    if (tokenField) {
      tokenField.classList.toggle("hidden", !fm.visible);
      setFieldLabelText(tokenField, fm.label);
      const input = controls.get("token_env");
      if (input) input.placeholder = fm.placeholder;
    }
    if (tokenTip) tokenTip.setAttribute("data-tip", fm.tip);
    if (basicField) basicField.classList.toggle("hidden", mode !== "basic");
    renderGuide();
  };

  // Live guardrail: a pasted secret (an invalid env var name) is
  // flagged in the field and keeps "Test connection" disabled.
  const updateEnvGuardrail = () => {
    const errors = remoteEnvVarNameErrors(readValues());
    for (const field of ["token_env", "basic_user_env"]) {
      const span = fieldErrors.get(field);
      if (!span) continue;
      const msg = errors[field];
      span.textContent = msg ?? "";
      span.classList.toggle("hidden", msg === undefined);
    }
    testBtn.disabled = Object.keys(errors).length > 0;
  };

  authSel.addEventListener("change", () => {
    syncAuthFields();
    updateWarning();
    updateEnvGuardrail();
  });
  for (const name of ["url", "token_env", "basic_user_env"]) {
    const c = controls.get(name);
    if (!c) continue;
    c.addEventListener("input", updateWarning);
    c.addEventListener("change", updateWarning);
  }
  for (const name of ["token_env", "basic_user_env"]) {
    const c = controls.get(name);
    if (!c) continue;
    c.addEventListener("input", renderGuide);
    c.addEventListener("input", updateEnvGuardrail);
  }

  testBtn.addEventListener("click", async () => {
    const v = readValues();
    // An invalid env var name (a pasted secret) never reaches the backend.
    if (Object.keys(remoteEnvVarNameErrors(v)).length > 0) {
      updateEnvGuardrail();
      return;
    }
    testBtn.disabled = true;
    testBtn.textContent = "Testing…";
    resultBox.classList.add("hidden");
    try {
      const res = await call("gui_test_remote_draft", {
        url: v.url,
        authMode: v.auth_mode,
        tokenEnv: v.token_env || null,
        basicUserEnv: v.auth_mode === "basic" ? v.basic_user_env || null : null,
      });
      if (res !== null && res.ok === true) {
        const version = typeof res.version === "string" ? res.version : "";
        resultBox.textContent = version
          ? `Connected — daemon version ${version}`
          : "Connected";
        resultBox.className = "modal-test-result modal-extra ok";
      } else {
        const banner = document.getElementById("error-text");
        const errorText =
          banner && banner.textContent !== ""
            ? banner.textContent
            : "Could not reach the daemon — check the URL and credentials.";
        resultBox.textContent = remoteTestErrorHint(errorText);
        resultBox.className = "modal-test-result modal-extra bad";
      }
    } finally {
      testBtn.textContent = "Test connection";
      updateEnvGuardrail();
    }
    resultBox.classList.remove("hidden");
  });

  syncAuthFields();
  updateWarning();
  updateEnvGuardrail();

  const fieldsWrap = document.getElementById("modal-fields");
  // Right under the env var inputs: basic_user_env is the last field
  // (hidden in bearer mode, so the guide then sits under token_env).
  if (basicField) basicField.insertAdjacentElement("afterend", guideBox);
  else if (tokenField) tokenField.insertAdjacentElement("afterend", guideBox);
  else fieldsWrap.append(guideBox);
  fieldsWrap.insertAdjacentElement("afterend", warningBox);
  fieldsWrap.insertAdjacentElement("afterend", testRow);
}

// ---------------------------------------------------------------------------
// host bar (remote daemon switcher)
// ---------------------------------------------------------------------------

function renderHostBar() {
  const select = document.getElementById("host-select");
  const status = document.getElementById("host-status");
  const testBtn = document.getElementById("host-test");
  if (!select || !status || !testBtn) return;
  const m = remoteHostModel(state.remotes, state.activeRemote, state.remoteStatus);
  select.replaceChildren();
  for (const o of m.options) {
    select.append(el("option", { value: o.value }, o.label));
  }
  select.value = m.active;
  if (stream.error !== null) {
    status.textContent = `${m.statusLabel} · stream error`;
    status.title = stream.error;
    status.className = "pill host-status host-err";
  } else {
    status.textContent = m.statusLabel;
    status.title = "";
    status.className = `pill host-status host-${m.statusKind}`;
  }
  testBtn.disabled = !m.isRemote;
}

async function selectHost(name) {
  state.activeRemote = name || null;
  state.remoteStatus = null;
  state.activeProject = null;
  resetProjectScopedState(state);
  renderHostBar();
  await subscribeStream();
  await loadProjects();
  await refreshView();
}

async function testActiveHost() {
  if (!state.activeRemote) return;
  const res = await call("gui_test_remote", { name: state.activeRemote });
  if (res === null) return; // call() already marked the host unreachable
  state.remoteStatus = { ok: res.ok === true, version: res.version ?? null };
  renderHostBar();
}

// ---------------------------------------------------------------------------
// live SSE stream (sse-desktop-live-updates)
// ---------------------------------------------------------------------------

// The stream is read on the Rust side (the webview CSP and the Bearer
// token forbid a direct EventSource), so the UI only talks to the
// gui_events_* bridge commands and the Tauri events they emit. This
// state is kept outside `state`: it survives the project-scoped reset
// and feeds no pure view model.
const stream = {
  rest: "", // trailing incomplete SSE frame, kept for the next chunk
  sse: { latest: null, recent: [] }, // the reduceSseEvent state
  reconnect: null, // the reconnectState backoff state
  lastId: null, // last applied frame id, sent back as Last-Event-ID
  current: null, // {remote, project} of the live subscription
  error: null, // last stream error text, shown in the host bar
};

const tauriEvent = window.__TAURI__?.event;

// The kinds that change what the floor and review views show: the QA
// verdict, the land verdicts and the ticket pipeline events.
const RELEVANT_PREFIXES = [
  "ticket.",
  "spec.",
  "plan.",
  "code.",
  "pr.",
  "gate.",
  "pm.",
  "ci.",
  "land.",
];

function isRelevantKind(kind) {
  if (typeof kind !== "string") return false;
  return (
    kind === "qa.finished" || RELEVANT_PREFIXES.some((p) => kind.startsWith(p))
  );
}

// A bridge event belongs to the live subscription only when its
// subscription matches the {remote, project} we subscribed with.
function isCurrentSubscription(payload) {
  const cur = stream.current;
  const sub = payload && payload.subscription;
  return (
    cur !== null &&
    sub !== null &&
    typeof sub === "object" &&
    sub.remote === cur.remote &&
    sub.project === cur.project
  );
}

/**
 * Subscribe the live stream for the current host and project. The
 * previous subscription is stopped first, and the last applied frame
 * id is sent back so the daemon replays what was missed. The stream
 * bridge commands are local-only and go straight to the invoke bridge,
 * never through call(), which would rewrite them to gui_remote_call.
 * A failed subscribe — including a not-yet-registered command — is
 * recorded as a stream error in the host bar; it never crashes and
 * never retries (the next host or project change subscribes again).
 */
async function subscribeStream() {
  const remotes =
    state.remotes && Array.isArray(state.remotes.remotes) ? state.remotes.remotes : [];
  const target = streamTarget(state.activeRemote, remotes, state.activeProject);
  if (stream.current !== null && invoke) {
    try {
      await invoke("gui_events_unsubscribe", { subscription: stream.current });
    } catch {
      // The old subscription is gone either way; the new one wins.
    }
  }
  stream.current = target;
  stream.error = null;
  stream.rest = "";
  renderHostBar();
  if (!invoke) return;
  try {
    await invoke("gui_events_subscribe", {
      subscription: target,
      lastEventId: stream.lastId,
    });
  } catch (err) {
    stream.error = err instanceof Error ? err.message : String(err);
    renderHostBar();
  }
}

function onSseConnected(payload) {
  if (!isCurrentSubscription(payload)) return;
  stream.error = null;
  stream.reconnect = reconnectState(stream.reconnect, "connected");
  renderHostBar();
}

function onSseFrame(payload) {
  if (!isCurrentSubscription(payload)) return;
  const text = payload && typeof payload.frame === "string" ? payload.frame : "";
  if (text === "") return;
  const parsed = parseSseFrames(stream.rest + text);
  stream.rest = parsed.rest;
  let relevant = false;
  for (const frame of parsed.frames) {
    const next = reduceSseEvent(stream.sse, frame);
    if (next === stream.sse) continue; // a duplicate id: already applied
    stream.sse = next;
    if (frame.id !== null && frame.id !== undefined) stream.lastId = String(frame.id);
    if (isRelevantKind(frame.event)) relevant = true;
  }
  if (relevant) refreshView();
}

function onSseClosed(payload) {
  if (!isCurrentSubscription(payload)) return;
  stream.error =
    payload && typeof payload.error === "string" && payload.error !== ""
      ? payload.error
      : "the live stream closed";
  const next = reconnectState(stream.reconnect, "error");
  stream.reconnect = next;
  renderHostBar();
  // One resubscribe per closed event, until the backoff reaches the
  // cap; then wait for the next host or project change.
  if (next.delayMs >= SSE_RECONNECT_CAP_MS) return;
  subscribeStream();
}

/** Listen to the three Tauri events the stream bridge emits. */
async function wireSseListeners() {
  if (!tauriEvent || typeof tauriEvent.listen !== "function") return;
  await tauriEvent.listen("fabricate://sse-connected", (e) =>
    onSseConnected(e.payload),
  );
  await tauriEvent.listen("fabricate://sse-frame", (e) => onSseFrame(e.payload));
  await tauriEvent.listen("fabricate://sse-closed", (e) => onSseClosed(e.payload));
}

// ---------------------------------------------------------------------------
// data loading
// ---------------------------------------------------------------------------

async function loadRegistry() {
  state.registryPath = await call("gui_registry_path", {});
  document.getElementById("registry-path").textContent =
    state.registryPath?.path ?? "";
}

async function loadProjects() {
  state.projects = await call("gui_list_projects", {});
  renderSidebar();
}

async function loadRemotes() {
  state.remotes = await call("gui_list_remotes", {});
  renderHostBar();
}

async function loadStatus() {
  state.status = await call("gui_project_status", {
    project: state.activeProject,
  });
}

async function loadGraph() {
  state.graph = await call("gui_code_graph", {
    project: state.activeProject,
    level: state.graphLevel,
  });
}

async function loadConfig() {
  state.config = await call("gui_get_config", {
    project: state.activeProject,
  });
  state.plugins = await call("gui_list_plugins", {
    project: state.activeProject,
  });
}

async function refreshView() {
  if (state.view === "floor" || state.view === "review") {
    await loadStatus();
    if (state.view === "floor") renderFloor();
    else renderReview();
  } else if (state.view === "graph") {
    await loadGraph();
    renderGraph();
  } else if (state.view === "config") {
    await loadConfig();
    renderConfig();
  } else if (state.view === "wizard") {
    renderWizard();
  }
}

// ---------------------------------------------------------------------------
// sidebar
// ---------------------------------------------------------------------------

function renderSidebar() {
  const list = document.getElementById("project-list");
  list.replaceChildren();
  const projects = (state.projects && state.projects.projects) || [];
  const activeName = state.activeProject ?? (state.projects && state.projects.selected) ?? null;

  if (projects.length === 0) {
    list.append(el("p", { class: "empty" }, "No projects registered."));
  }
  for (const p of projects) {
    const badge = projectBadge(p);
    const name = el("span", { class: "project-name" }, p.name ?? "");
    const remove = el(
      "button",
      { class: "remove-btn", type: "button", title: `Remove ${p.name}` },
      "\u00d7",
    );
    remove.addEventListener("click", (e) => {
      e.stopPropagation();
      removeProject(p.name);
    });
    const item = el(
      "div",
      { class: "project" + (p.name === activeName ? " active" : "") },
      name,
      el("span", { class: `badge tone-${badge.tone}` }, badge.label),
      remove,
    );
    item.addEventListener("click", () => selectProject(p.name));
    list.append(item);
  }
}

async function selectProject(name) {
  state.activeProject = name;
  resetProjectScopedState(state);
  await call("gui_use_project", { name });
  await loadProjects();
  await subscribeStream();
  await refreshView();
}

async function removeProject(name) {
  if (!window.confirm(`Remove project "${name}"?`)) return;
  await call("gui_remove_project", { name });
  if (state.activeProject === name) state.activeProject = null;
  resetProjectScopedState(state);
  await loadProjects();
  await subscribeStream();
  await refreshView();
}

// ---------------------------------------------------------------------------
// Factory Floor
// ---------------------------------------------------------------------------

function coverageBar(m) {
  if (m.coveragePercent === null) {
    return el(
      "div",
      { class: "coverage" },
      el("span", { class: "coverage-label" }, "Coverage: no data yet"),
    );
  }
  const pct = m.coveragePercent;
  const min = m.coverageMin;
  const ok = min === null || pct >= min;
  const bar = svgEl(
    "svg",
    {
      class: "coverage-svg",
      viewBox: "0 0 100 10",
      preserveAspectRatio: "none",
      role: "img",
      "aria-label": `coverage ${pct}%`,
    },
    svgEl("rect", {
      class: "coverage-track",
      x: 0,
      y: 0,
      width: 100,
      height: 10,
    }),
    svgEl("rect", {
      class: `coverage-fill ${ok ? "ok" : "warn"}`,
      x: 0,
      y: 0,
      width: Math.max(0, Math.min(100, pct)),
      height: 10,
    }),
  );
  if (min !== null) {
    bar.append(
      svgEl("line", {
        class: "coverage-min",
        x1: Math.max(0, Math.min(100, min)),
        y1: 0,
        x2: Math.max(0, Math.min(100, min)),
        y2: 10,
      }),
    );
  }
  return el(
    "div",
    { class: "coverage" },
    el(
      "span",
      { class: "coverage-label" },
      `Coverage ${pct}%` + (min !== null ? ` (minimum ${min}%)` : ""),
    ),
    bar,
  );
}

function renderFloor() {
  const main = document.getElementById("main");
  main.replaceChildren();
  const m = floorModel(state.status);

  main.append(
    el(
      "header",
      { class: "view-header" },
      el("h2", {}, m.factory ?? "Factory"),
      el(
        "div",
        { class: "view-sub" },
        m.repoUrl ? extLink(m.repoUrl, m.repo) : m.repo,
        ` · version ${m.version ?? "—"}`,
      ),
      el("button", { class: "btn", id: "open-ticket", type: "button" }, "Open ticket…"),
    ),
  );
  document.getElementById("open-ticket").addEventListener("click", openTicketFlow);

  if (m.attention.length > 0) {
    const banner = el("div", { class: "attention" }, el("strong", {}, "Needs your attention"));
    for (const a of m.attention) {
      banner.append(el("div", { class: "attention-line" }, a.text));
    }
    main.append(banner);
  }

  main.append(coverageBar(m));

  const counts = [
    ["Open", m.counts.open],
    ["In progress", m.counts.in_progress],
    ["Awaiting PM", m.counts.awaiting_pm],
    ["Held gates", m.counts.held_gates],
    ["Escalated", m.counts.escalated],
    ["Closed", m.counts.closed],
  ];
  const countsRow = el("div", { class: "counts" });
  for (const [label, value] of counts) {
    countsRow.append(
      el(
        "div",
        { class: "count" },
        el("span", { class: "count-value" }, String(value)),
        el("span", { class: "count-label" }, label),
      ),
    );
  }
  main.append(countsRow);

  const totalOpen = m.lanes.reduce((s, l) => s + l.tickets.length, 0);
  if (totalOpen === 0) {
    main.append(el("p", { class: "empty" }, "No open tickets — the floor is quiet."));
  } else {
    const lanes = el("div", { class: "lanes" });
    for (const lane of m.lanes) {
      const laneEl = el(
        "div",
        { class: "lane" },
        el(
          "div",
          { class: "lane-head" },
          el("span", { class: "lane-label" }, lane.label),
          el("span", { class: "lane-meta" }, `median ${lane.medianText}`),
        ),
      );
      if (lane.tickets.length === 0) {
        laneEl.append(el("div", { class: "lane-empty" }, "—"));
      }
      for (const t of lane.tickets) {
        const card = el("div", { class: "card" });
        const top = el("div", { class: "card-top" });
        if (t.issueUrl) top.append(extLink(t.issueUrl, t.ticket));
        else top.append(el("span", { class: "card-ticket" }, t.ticket));
        const right = el("span", { class: "card-right" });
        if (t.prText) {
          right.append(
            t.prUrl ? extLink(t.prUrl, t.prText) : el("span", { class: "card-pr" }, t.prText),
          );
        }
        if (t.overdue) right.append(el("span", { class: "badge tone-bad" }, "overdue"));
        top.append(right);
        card.append(top);
        if (t.title) card.append(el("div", { class: "card-title" }, t.title));
        card.append(el("div", { class: "card-eta" }, `ETA ${t.etaText}`));
        for (const f of t.flags) card.append(el("div", { class: "card-flag" }, f));
        laneEl.append(card);
      }
      lanes.append(laneEl);
    }
    main.append(lanes);
  }

  if (m.failingChecks.length > 0) {
    const fc = el("div", { class: "failing" }, el("h3", {}, "Failing checks"));
    const ul = el("ul");
    for (const f of m.failingChecks) {
      ul.append(el("li", {}, `${f.ticket} · ${f.check}: ${f.text}`));
    }
    fc.append(ul);
    main.append(fc);
  }

  const train = mergeTrainModel(state.status);
  const trainSection = el(
    "div",
    { class: "failing" },
    el("h3", {}, "Merge train"),
  );
  if (train.queue.length === 0) {
    trainSection.append(el("p", { class: "empty" }, train.queueText));
  } else {
    const ul = el("ul");
    for (const e of train.queue) {
      ul.append(
        el(
          "li",
          {},
          el(
            "span",
            { class: `badge ${e.state === "head" ? "tone-ok" : "tone-warn"}` },
            e.state,
          ),
          e.label,
        ),
      );
    }
    trainSection.append(ul);
  }
  trainSection.append(
    el(
      "div",
      { class: "attention-line" },
      train.deploy ? train.deploy.text : train.deployText,
    ),
  );
  main.append(trainSection);
}

// ---------------------------------------------------------------------------
// Review & Gates
// ---------------------------------------------------------------------------

function preserveReviewNote() {
  if (state.review) {
    const ta = document.getElementById("review-note");
    if (ta) state.review.note = ta.value;
  }
}

/** The CI badge class for a ciModel tone (a plain "badge" for "none"). */
function ciBadgeClass(tone) {
  return tone === "ok"
    ? "badge tone-ok"
    : tone === "warn"
      ? "badge tone-warn"
      : tone === "bad"
        ? "badge tone-bad"
        : "badge";
}

function renderReview() {
  const main = document.getElementById("main");
  main.replaceChildren();
  const m = floorModel(state.status);
  const head = el("div", { class: "review-head" });
  head.append(el("h2", {}, "Review & Gates"));
  if (m.repoUrl) head.append(extLink(m.repoUrl, m.repo));
  main.append(head);

  const queue = reviewQueue(state.status);
  const layout = el("div", { class: "review-layout" });
  const list = el("div", { class: "review-list" });

  if (queue.length === 0) {
    list.append(el("p", { class: "empty" }, "Nothing is waiting for you."));
  }
  for (const item of queue) {
    const active =
      state.review &&
      state.review.ticket === item.ticket &&
      state.review.kind === item.kind;
    const row = el("div", {
      class: "review-item" + (active ? " active" : ""),
      role: "button",
      tabindex: "0",
    });
    row.append(
      el(
        "span",
        { class: `kind-tag kind-${item.kind}` },
        item.kind === "pm" ? "PM" : "Gate",
      ),
    );
    if (item.issueUrl) row.append(extLink(item.issueUrl, item.ticket));
    else row.append(el("span", { class: "review-ticket" }, item.ticket));
    row.append(el("span", { class: "review-text" }, item.text.slice(item.ticket.length)));
    const ci = ciModel(state.status, item.ticket);
    row.append(el("span", { class: ciBadgeClass(ci.tone) }, ci.text));
    row.addEventListener("click", () => selectReview(item));
    row.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        selectReview(item);
      }
    });
    list.append(row);
  }

  layout.append(list, el("div", { class: "review-detail", id: "review-detail" }));
  main.append(layout);
  renderReviewDetail();
}

function resultText(kind, res) {
  if (!res) return "No result returned.";
  if (kind === "pm") {
    let t = `Recorded "${res.decision ?? ""}" for ${res.ticket ?? ""}.`;
    if (res.post_error) t += ` The GitHub comment failed: ${res.post_error}`;
    else if (res.posted) t += ` Posted as ${res.posted}.`;
    return t;
  }
  return `Recorded gate outcome for ${res.ticket ?? ""}.`;
}

function renderReviewDetail() {
  const wrap = document.getElementById("review-detail");
  if (!wrap) return;
  wrap.replaceChildren();
  const r = state.review;
  if (!r) {
    wrap.append(
      el("p", { class: "empty" }, "Select an item from the list to see its briefing."),
    );
    return;
  }

  const ticketEl = r.issueUrl ? extLink(r.issueUrl, r.ticket) : r.ticket;
  const ci = ciModel(state.status, r.ticket);
  const ciLine = el("p", { class: ciBadgeClass(ci.tone) }, ci.text);

  if (r.kind === "pm") {
    wrap.append(el("h3", {}, "Briefing — ", ticketEl));
    wrap.append(ciLine);
    let briefText;
    if (!r.loaded) briefText = "Loading briefing…";
    else if (r.brief && typeof r.brief.briefing === "string")
      briefText = r.brief.briefing;
    else briefText = "No briefing available.";
    wrap.append(el("pre", { class: "briefing" }, briefText));

    const share = el(
      "label",
      { class: "share" },
      el("input", { type: "checkbox", checked: r.shareable }),
      el("span", {}, "Shareable"),
    );
    share.querySelector("input").addEventListener("change", (e) =>
      toggleShareable(e.target.checked),
    );
    wrap.append(share);

    wrap.append(
      el(
        "label",
        { class: "note-label" },
        "Note",
        el("textarea", { id: "review-note", rows: "3", value: r.note ?? "" }),
      ),
    );

    const actions = el(
      "div",
      { class: "actions" },
      el("button", { class: "btn ok", type: "button" }, "Approve"),
      el("button", { class: "btn", type: "button" }, "Revise"),
      el("button", { class: "btn", type: "button" }, "Respec"),
    );
    actions.children[0].addEventListener("click", () => decidePm("approve"));
    actions.children[1].addEventListener("click", () => decidePm("revise"));
    actions.children[2].addEventListener("click", () => decidePm("respec"));
    wrap.append(actions);

    if (r.result) wrap.append(el("div", { class: "result" }, resultText("pm", r.result)));
  } else {
    wrap.append(el("h3", {}, "Gate — ", ticketEl));
    wrap.append(ciLine);
    wrap.append(
      el(
        "label",
        { class: "note-label" },
        "Reason",
        el("textarea", { id: "review-note", rows: "3", value: r.note ?? "" }),
      ),
    );
    const actions = el(
      "div",
      { class: "actions" },
      el("button", { class: "btn ok", type: "button" }, "Pass"),
      el("button", { class: "btn bad", type: "button" }, "Fail"),
    );
    actions.children[0].addEventListener("click", () => resolveGate("pass"));
    actions.children[1].addEventListener("click", () => resolveGate("fail"));
    wrap.append(actions);

    if (r.result)
      wrap.append(el("div", { class: "result" }, resultText("gate", r.result)));
  }
}

async function selectReview(item) {
  state.review = {
    ticket: item.ticket,
    kind: item.kind,
    issueUrl: item.issueUrl ?? null,
    brief: null,
    shareable: false,
    note: "",
    result: null,
    loaded: false,
  };
  renderReview();
  if (item.kind === "pm") {
    state.review.brief = await call("gui_pm_brief", {
      project: state.activeProject,
      ticket: item.ticket,
      shareable: false,
    });
    state.review.loaded = true;
    renderReviewDetail();
  }
}

async function toggleShareable(shareable) {
  if (!state.review) return;
  preserveReviewNote();
  state.review.shareable = shareable;
  state.review.brief = await call("gui_pm_brief", {
    project: state.activeProject,
    ticket: state.review.ticket,
    shareable,
  });
  renderReviewDetail();
}

async function decidePm(decision) {
  if (!state.review) return;
  const note = document.getElementById("review-note")?.value.trim() ?? "";
  const res = await call("gui_pm_decide", {
    project: state.activeProject,
    ticket: state.review.ticket,
    decision,
    note: note || null,
  });
  state.review.result = res;
  state.review.note = "";
  await loadStatus();
  renderReview();
}

async function resolveGate(outcome) {
  if (!state.review) return;
  const note = document.getElementById("review-note")?.value.trim() ?? "";
  const res = await call("gui_gate_resolve", {
    project: state.activeProject,
    ticket: state.review.ticket,
    outcome,
    note: note || null,
  });
  state.review.result = res;
  state.review.note = "";
  await loadStatus();
  renderReview();
}

// ---------------------------------------------------------------------------
// Code Graph
// ---------------------------------------------------------------------------

function buildGraphSvg(m) {
  const svg = svgEl("svg", {
    class: "graph-svg",
    viewBox: `0 0 ${m.width} ${m.height}`,
    width: m.width,
    height: m.height,
  });

  const defs = svgEl("defs");
  const marker = svgEl("marker", {
    id: "arrowhead",
    viewBox: "0 0 10 10",
    refX: 10,
    refY: 5,
    markerWidth: 8,
    markerHeight: 8,
    orient: "auto",
  });
  marker.append(svgEl("path", { d: "M 0 0 L 10 5 L 0 10 z", class: "arrowhead" }));
  defs.append(marker);
  svg.append(defs);

  for (const e of m.edges) {
    svg.append(
      svgEl("line", {
        class: "edge" + (e.kind === "contains" ? " contains" : ""),
        x1: e.x1,
        y1: e.y1,
        x2: e.x2,
        y2: e.y2,
        "marker-end": "url(#arrowhead)",
      }),
    );
  }

  for (const n of m.nodes) {
    const g = svgEl("g", { class: "node" });
    const title = svgEl("title");
    title.textContent = `${n.id}\n${n.path}`;
    g.append(
      svgEl("rect", {
        class: "node-rect",
        x: n.x,
        y: n.y,
        width: n.w,
        height: n.h,
        rx: 8,
      }),
      svgEl("text", { class: "node-name", x: n.x + 10, y: n.y + n.h / 2 }, n.name),
      svgEl("text", {
        class: "node-badge",
        x: n.x + n.w - 10,
        y: n.y + n.h / 2,
        "text-anchor": "end",
      }, n.badge),
      title,
    );
    svg.append(g);
  }

  return svg;
}

function renderGraph() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Code Graph"));

  const toggle = el("div", { class: "graph-toggle" });
  const crateBtn = el(
    "button",
    {
      class: "toggle-btn" + (state.graphLevel === "crate" ? " active" : ""),
      type: "button",
    },
    "Crates & packages",
  );
  const moduleBtn = el(
    "button",
    {
      class: "toggle-btn" + (state.graphLevel === "module" ? " active" : ""),
      type: "button",
    },
    "Modules",
  );
  crateBtn.addEventListener("click", () => setGraphLevel("crate"));
  moduleBtn.addEventListener("click", () => setGraphLevel("module"));
  toggle.append(crateBtn, moduleBtn);
  main.append(toggle);

  if (state.graph && state.graph.error) {
    main.append(el("div", { class: "attention" }, state.graph.error));
    return;
  }

  const m = graphModel(state.graph, state.graphLevel);

  // Language legend with per-language node counts (badges from the model).
  const counts = {};
  const badgeByLang = {};
  for (const n of m.nodes) {
    counts[n.language] = (counts[n.language] ?? 0) + 1;
    if (!(n.language in badgeByLang)) badgeByLang[n.language] = n.badge;
  }
  const legend = el("div", { class: "legend" });
  for (const lang of Object.keys(counts).sort()) {
    legend.append(
      el(
        "span",
        { class: "legend-item" },
        el("span", { class: "lang-badge" }, badgeByLang[lang] ?? "?"),
        el("span", {}, `${lang} (${counts[lang]})`),
      ),
    );
  }
  main.append(legend);

  if (m.nodes.length === 0) {
    main.append(el("p", { class: "empty" }, "No nodes to draw."));
    return;
  }
  main.append(el("div", { class: "graph-scroll" }, buildGraphSvg(m)));
}

async function setGraphLevel(level) {
  if (state.graphLevel === level) return;
  state.graphLevel = level;
  await loadGraph();
  renderGraph();
}

// ---------------------------------------------------------------------------
// Config & Plugins
// ---------------------------------------------------------------------------

function allConfigFields() {
  return configFormModel(state.config).flatMap((s) => s.fields);
}

function configChanges() {
  return configFormChanges(allConfigFields(), state.configEdits);
}

function updateConfigButtons() {
  const has = configChanges().length > 0;
  for (const id of ["cfg-dry", "cfg-save"]) {
    const b = document.getElementById(id);
    if (b) b.disabled = !has;
  }
}

function configFieldControl(f) {
  const hasEdit = Object.prototype.hasOwnProperty.call(state.configEdits, f.key);
  const edited = state.configEdits[f.key];
  if (!f.editable || f.inputType === "badge") {
    let text;
    let tone = "ok";
    if (f.type === "secret_ref") {
      if (typeof f.value === "number") text = String(f.value);
      else if (f.value === null) {
        text = "not configured";
        tone = "warn";
      } else text = "configured";
    } else {
      text = f.value === null || f.value === undefined ? "—" : String(f.value);
    }
    return el("span", { class: `badge tone-${tone} config-badge` }, text);
  }
  const onEdit = (raw) => {
    state.configEdits[f.key] = raw;
    updateConfigButtons();
  };
  if (f.inputType === "checkbox") {
    const c = el("input", {
      type: "checkbox",
      checked: hasEdit ? edited === true : f.value === true,
    });
    c.addEventListener("change", () => onEdit(c.checked));
    return c;
  }
  if (f.inputType === "select") {
    const c = el("select", {});
    const opts = [];
    if (f.value === null) opts.push({ value: "", label: "(not set)" });
    for (const o of f.options || []) {
      opts.push(
        typeof o === "string"
          ? { value: o, label: o }
          : { value: String(o.value), label: o.label ?? String(o.value) },
      );
    }
    const current = hasEdit
      ? String(edited)
      : f.value === null || f.value === undefined
        ? ""
        : String(f.value);
    if (current !== "" && !opts.some((o) => o.value === current)) {
      opts.push({ value: current, label: current });
    }
    for (const o of opts) c.append(el("option", { value: o.value }, o.label));
    c.value = current;
    c.addEventListener("change", () => onEdit(c.value));
    return c;
  }
  const c = el("input", {
    type: f.inputType === "number" ? "number" : "text",
    value: hasEdit
      ? String(edited)
      : f.value === null || f.value === undefined
        ? ""
        : String(f.value),
  });
  c.addEventListener("input", () => onEdit(c.value));
  c.addEventListener("change", () => onEdit(c.value));
  return c;
}

function renderConfigSection(sec) {
  const fs = el("fieldset", { class: "config-group" });
  fs.append(el("legend", {}, sec.label));
  for (const f of sec.fields) {
    const row = el("div", { class: "config-field" });
    const meta = el("div", { class: "config-field-meta" });
    meta.append(el("span", { class: "config-field-label" }, f.label));
    if (f.description) {
      meta.append(
        el(
          "span",
          {
            class: "help-tip",
            tabindex: "0",
            role: "note",
            "aria-label": f.description,
            "data-tip": f.description,
          },
          "?",
        ),
      );
    }
    row.append(meta);
    row.append(configFieldControl(f));
    if (f.description) {
      row.append(el("div", { class: "config-field-help" }, f.description));
    }
    fs.append(row);
  }
  return fs;
}

function renderConfigActions() {
  const dry = el(
    "button",
    { class: "btn", id: "cfg-dry", type: "button" },
    "Dry-run preview",
  );
  const save = el("button", { class: "btn ok", id: "cfg-save", type: "button" }, "Save");
  dry.addEventListener("click", previewConfigChanges);
  save.addEventListener("click", saveConfigChanges);
  return el("div", { class: "actions" }, dry, save);
}

function showConfigResult(text) {
  const r = document.getElementById("config-result");
  if (!r) return;
  r.textContent = text;
  r.classList.remove("hidden");
}

function appendDiffLines(diff, res) {
  for (const line of diffPreview(res)) {
    const cls = line.sign === "+" ? "add" : line.sign === "-" ? "del" : "ctx";
    const prefix = line.sign === " " ? "  " : line.sign + " ";
    diff.append(el("span", { class: `diff-line ${cls}` }, prefix + line.text));
  }
}

async function previewConfigChanges() {
  const changes = configChanges();
  const diff = document.getElementById("config-diff");
  if (!diff) return;
  diff.replaceChildren();
  diff.classList.add("hidden");
  for (const c of changes) {
    const res = await call("gui_set_config", {
      project: state.activeProject,
      key: c.key,
      value: c.value,
      dryRun: true,
    });
    if (res === null || res.ok === false) {
      showConfigResult(`Dry run failed at ${c.key} — see the error banner.`);
      return;
    }
    diff.append(el("div", { class: "diff-key" }, c.key));
    appendDiffLines(diff, res);
  }
  diff.classList.remove("hidden");
}

async function saveConfigChanges() {
  const changes = configChanges();
  for (const c of changes) {
    const res = await call("gui_set_config", {
      project: state.activeProject,
      key: c.key,
      value: c.value,
      dryRun: false,
    });
    if (res === null || res.ok === false) {
      showConfigResult(`Saving ${c.key} failed — see the error banner.`);
      return;
    }
  }
  state.configEdits = {};
  await loadConfig();
  renderConfig();
  showConfigResult("Configuration saved.");
}

function renderPlugins() {
  const wrap = document.getElementById("plugins-wrap");
  if (!wrap) return;
  wrap.replaceChildren();
  const rows = pluginRows(state.plugins);
  if (rows.length === 0) {
    wrap.append(el("p", { class: "empty" }, "No plugins configured."));
    return;
  }
  const table = el(
    "table",
    {},
    el(
      "thead",
      {},
      el(
        "tr",
        {},
        el("th", {}, "Name"),
        el("th", {}, "Kind"),
        el("th", {}, "Source"),
        el("th", {}, "Version"),
        el("th", {}, "Enabled"),
      ),
    ),
  );
  const tbody = el("tbody");
  for (const p of rows) {
    const toggle = el(
      "button",
      { class: "toggle" + (p.enabled ? " on" : ""), type: "button" },
      p.enabled ? "enabled" : "disabled",
    );
    toggle.addEventListener("click", () => togglePlugin(p.name, !p.enabled));
    tbody.append(
      el(
        "tr",
        {},
        el("td", {}, p.name),
        el("td", {}, p.kind),
        el("td", { class: "value" }, p.source),
        el("td", {}, p.version ?? "—"),
        el("td", {}, toggle),
      ),
    );
  }
  table.append(tbody);
  wrap.append(table);
}

async function togglePlugin(name, enabled) {
  const res = await call("gui_set_plugin_enabled", {
    project: state.activeProject,
    name,
    enabled,
  });
  if (res === null) return;
  const plugins = await call("gui_list_plugins", { project: state.activeProject });
  if (plugins !== null) {
    state.plugins = plugins;
    renderPlugins();
  }
}

function renderConfig() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Config & Plugins"));

  const sections = configFormModel(state.config);
  const configSection = el("div", { class: "config-section" }, el("h3", {}, "Configuration"));
  if (sections.length === 0) {
    configSection.append(el("p", { class: "empty" }, "No configuration loaded."));
  } else {
    for (const sec of sections) configSection.append(renderConfigSection(sec));
    configSection.append(renderConfigActions());
    configSection.append(el("div", { class: "diff hidden", id: "config-diff" }));
    configSection.append(el("div", { class: "result hidden", id: "config-result" }));
  }
  main.append(configSection);
  updateConfigButtons();

  const pluginSection = el("div", { class: "config-section" }, el("h3", {}, "Plugins"));
  const addBtn = el(
    "button",
    { class: "btn", id: "add-plugin", type: "button" },
    "Add plugin…",
  );
  addBtn.addEventListener("click", openAddPluginModal);
  pluginSection.append(el("div", { class: "actions" }, addBtn));
  pluginSection.append(el("div", { id: "plugins-wrap" }));
  main.append(pluginSection);
  renderPlugins();
}

// ---------------------------------------------------------------------------
// Wizard
// ---------------------------------------------------------------------------

function renderWizardProbe() {
  const wrap = document.getElementById("wiz-probe");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.probe) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Run the probe to see this machine's hardware and tier.",
      ),
    );
    return;
  }
  const m = probeModel(state.wizard.probe);
  if (m.summary) wrap.append(el("p", { class: "view-sub" }, m.summary));

  const table = el(
    "table",
    {},
    el("thead", {}, el("tr", {}, el("th", {}, "Item"), el("th", {}, "Value"))),
  );
  const tbody = el("tbody");
  for (const r of m.rows) {
    tbody.append(
      el("tr", {}, el("td", {}, r.label), el("td", { class: "value" }, r.value)),
    );
  }
  table.append(tbody);
  wrap.append(table);

  if (m.warnings.length > 0) {
    const w = el("div", { class: "attention" }, el("strong", {}, "Warnings"));
    for (const line of m.warnings) {
      w.append(el("div", { class: "attention-line" }, line));
    }
    wrap.append(w);
  }

  if (m.tools.length > 0) {
    const tools = el(
      "table",
      {},
      el(
        "thead",
        {},
        el(
          "tr",
          {},
          el("th", {}, "Tool"),
          el("th", {}, "Found"),
          el("th", {}, "Path"),
        ),
      ),
    );
    const tbody = el("tbody");
    for (const t of m.tools) {
      tbody.append(
        el(
          "tr",
          {},
          el("td", {}, t.name),
          el("td", {}, t.found ? "yes" : "no"),
          el("td", { class: "value" }, t.path ?? "not found"),
        ),
      );
    }
    tools.append(tbody);
    wrap.append(tools);
  }
}

function renderWizardOnboard() {
  const wrap = document.getElementById("wiz-onboard");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.onboard) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Enter a repo to preview or onboard it.",
      ),
    );
    return;
  }
  const m = onboardModel(state.wizard.onboard);
  wrap.append(
    el(
      "p",
      {},
      `${m.title} — config ${m.createdConfig ? "created" : "existing"}: ${m.configPath}`,
    ),
  );
  if (m.configText) wrap.append(el("pre", { class: "briefing" }, m.configText));
  if (state.wizard.onboarded) {
    wrap.append(
      el(
        "div",
        { class: "result" },
        "Onboarded — the project list is up to date.",
      ),
    );
  }
}

function renderWizardCheck() {
  const wrap = document.getElementById("wiz-check");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.check) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Run the checks to see how ready this project is.",
      ),
    );
    return;
  }
  const m = checkModel(state.wizard.check);
  const head = el(
    "div",
    { class: "wizard-verdict" },
    el("span", { class: `badge tone-${m.tone}` }, m.verdict || "unknown"),
  );
  if (m.project) head.append(el("span", { class: "view-sub" }, `project ${m.project}`));
  wrap.append(head);

  const table = el(
    "table",
    {},
    el(
      "thead",
      {},
      el(
        "tr",
        {},
        el("th", {}, "Check"),
        el("th", {}, "Status"),
        el("th", {}, "Detail"),
        el("th", {}, "Hint"),
      ),
    ),
  );
  const tbody = el("tbody");
  for (const c of m.checks) {
    tbody.append(
      el(
        "tr",
        {},
        el("td", {}, c.label),
        el("td", {}, el("span", { class: `badge tone-${c.tone}` }, c.status || "—")),
        el("td", { class: "value" }, c.detail),
        el("td", {}, c.hint),
      ),
    );
  }
  table.append(tbody);
  wrap.append(table);
}

async function runProbe() {
  const btn = document.getElementById("wiz-probe-btn");
  if (btn) {
    btn.disabled = true;
    btn.textContent = "Probing…";
  }
  try {
    state.wizard.probe = await call("gui_probe_hardware", {});
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Probe hardware";
    }
  }
  renderWizardProbe();
}

async function runNetworkProbe() {
  const btn = document.getElementById("wiz-net-btn");
  const targets = document.getElementById("wiz-net-targets").value.trim();
  const includeLan = document.getElementById("wiz-net-lan").checked;
  if (btn) {
    btn.disabled = true;
    btn.textContent = "Probing network…";
  }
  try {
    state.wizard.networkProbe = await call("gui_probe_network", {
      targets: targets || null,
      includeLan,
    });
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Probe network";
    }
  }
  renderNetworkProbe();
}

function renderNetworkProbe() {
  const wrap = document.getElementById("wiz-net-results");
  if (!wrap) return;
  wrap.replaceChildren();
  if (!state.wizard.networkProbe) {
    wrap.append(
      el(
        "p",
        { class: "empty" },
        "Probe the network to find running daemons on this LAN.",
      ),
    );
    return;
  }
  const m = networkProbeModel(state.wizard.networkProbe);
  wrap.append(
    el("p", {}, `Scanned ${m.hostsScanned} host(s), ${m.portsProbed} port(s).`),
  );
  if (m.lanInterfaces.length > 0) {
    const lanText = m.lanInterfaces
      .map((i) => {
        const name = typeof i.name === "string" ? i.name : "";
        const ip = typeof i.ip === "string" ? i.ip : "";
        const prefix = typeof i.prefix_len === "number" ? `/${i.prefix_len}` : "";
        return `${name} ${ip}${prefix}`.trim();
      })
      .join(", ");
    wrap.append(el("p", { class: "view-sub" }, `Detected LAN interfaces: ${lanText}`));
  }
  if (m.note) wrap.append(el("div", { class: "attention" }, m.note));
  if (m.reachable.length === 0) {
    wrap.append(el("p", { class: "empty" }, "No reachable services found."));
  } else {
    const table = el(
      "table",
      {},
      el(
        "thead",
        {},
        el(
          "tr",
          {},
          el("th", {}, "Host"),
          el("th", {}, "Port"),
          el("th", {}, "Service"),
        ),
      ),
    );
    const tbody = el("tbody");
    for (const r of m.reachable) {
      tbody.append(
        el(
          "tr",
          {},
          el("td", {}, r.host),
          el("td", {}, r.port === null ? "—" : String(r.port)),
          el("td", {}, r.service),
        ),
      );
    }
    table.append(tbody);
    wrap.append(table);
  }
}

async function runOnboard(dryRun) {
  const name = document.getElementById("wiz-name").value.trim();
  const repoPath = document.getElementById("wiz-repo").value.trim();
  const stateRoot = document.getElementById("wiz-state-root").value.trim();
  if (!name || !repoPath) {
    showError("A project name and a repo path are required.");
    return;
  }
  const res = await call("gui_onboard_repo", {
    name,
    repoPath,
    stateRoot: stateRoot || null,
    dryRun,
  });
  if (res === null) return;
  state.wizard.onboard = res;
  state.wizard.onboarded = !dryRun;
  if (!dryRun) await loadProjects();
  renderWizardOnboard();
}

async function runChecks() {
  state.wizard.check = await call("gui_wizard_check", {
    project: state.activeProject,
  });
  renderWizardCheck();
}

function renderWizard() {
  const main = document.getElementById("main");
  main.replaceChildren();
  main.append(el("h2", {}, "Wizard"));

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "1. Hardware probe"),
      el(
        "div",
        { class: "actions" },
        el("button", { class: "btn", id: "wiz-probe-btn", type: "button" }, "Probe hardware"),
      ),
      el("div", { id: "wiz-probe" }),
    ),
  );
  document.getElementById("wiz-probe-btn").addEventListener("click", runProbe);

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "2. Network probe"),
      el(
        "label",
        { class: "field" },
        "Targets",
        el("textarea", {
          id: "wiz-net-targets",
          placeholder: "192.168.1.0/24, 192.168.1.10-20, 100.64.0.5:7742",
          rows: "3",
        }),
      ),
      el(
        "label",
        { class: "field" },
        el("input", { id: "wiz-net-lan", type: "checkbox" }),
        "Include detected local LAN subnets",
      ),
      el(
        "div",
        { class: "actions" },
        el(
          "button",
          { class: "btn", id: "wiz-net-fill-lan", type: "button" },
          "Fill from detected LAN",
        ),
        el("button", { class: "btn", id: "wiz-net-btn", type: "button" }, "Probe network"),
      ),
      el("div", { id: "wiz-net-results" }),
    ),
  );
  document.getElementById("wiz-net-fill-lan").addEventListener("click", () => {
    if (!state.wizard.probe) return;
    const m = probeModel(state.wizard.probe);
    if (m.lanQuickFill !== "") {
      document.getElementById("wiz-net-targets").value = m.lanQuickFill;
    }
  });
  document.getElementById("wiz-net-btn").addEventListener("click", runNetworkProbe);

  const form = el(
    "div",
    { class: "config-form" },
    el(
      "label",
      { class: "field" },
      "Project name",
      el("input", {
        id: "wiz-name",
        type: "text",
        autocomplete: "off",
        placeholder: "e.g. myrepo",
      }),
    ),
    el(
      "label",
      { class: "field" },
      "Local repo path",
      el("input", {
        id: "wiz-repo",
        type: "text",
        autocomplete: "off",
        placeholder: "/abs/path/to/repo",
      }),
    ),
    el(
      "label",
      { class: "field" },
      "State root (optional)",
      el("input", {
        id: "wiz-state-root",
        type: "text",
        autocomplete: "off",
        placeholder: "default: .fabricate",
      }),
    ),
    el(
      "div",
      { class: "actions" },
      el("button", { class: "btn", id: "wiz-preview", type: "button" }, "Preview (dry run)"),
      el("button", { class: "btn ok", id: "wiz-onboard-btn", type: "button" }, "Onboard"),
    ),
  );
  document.getElementById("wiz-preview").addEventListener("click", () => runOnboard(true));
  document.getElementById("wiz-onboard-btn").addEventListener("click", () => runOnboard(false));

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "3. Onboard a repo"),
      form,
      el("div", { id: "wiz-onboard" }),
    ),
  );

  main.append(
    el(
      "div",
      { class: "config-section" },
      el("h3", {}, "4. Readiness check"),
      el(
        "div",
        { class: "actions" },
        el("button", { class: "btn", id: "wiz-check-btn", type: "button" }, "Run checks"),
      ),
      el("div", { id: "wiz-check" }),
    ),
  );
  document.getElementById("wiz-check-btn").addEventListener("click", runChecks);

  renderWizardProbe();
  renderNetworkProbe();
  renderWizardOnboard();
  renderWizardCheck();
}

// ---------------------------------------------------------------------------
// wiring & init
// ---------------------------------------------------------------------------

function switchView(view) {
  state.view = view;
  state.review = null;
  document
    .querySelectorAll("#tabs .tab")
    .forEach((b) => b.classList.toggle("active", b.dataset.view === view));
  refreshView();
}

function init() {
  if (!invoke) {
    document.getElementById("fatal-banner").classList.remove("hidden");
  }
  applyTheme(readStoredTheme(safeStorage()));
  document.getElementById("error-dismiss").addEventListener("click", () => {
    document.getElementById("error-banner").classList.add("hidden");
  });

  document.querySelectorAll("#tabs .tab").forEach((btn) => {
    btn.addEventListener("click", () => switchView(btn.dataset.view));
  });
  document.getElementById("refresh").addEventListener("click", async () => {
    await loadProjects();
    await refreshView();
  });
  document.getElementById("theme-toggle").addEventListener("click", () => {
    const storage = safeStorage();
    const next = nextTheme(readStoredTheme(storage));
    writeStoredTheme(storage, next);
    applyTheme(next);
  });
  document.getElementById("add-project").addEventListener("click", openAddProjectModal);

  document.getElementById("host-select").addEventListener("change", (e) => {
    selectHost(e.target.value);
  });
  document.getElementById("host-test").addEventListener("click", testActiveHost);
  document.getElementById("add-remote").addEventListener("click", openAddRemoteModal);

  document.getElementById("modal-form").addEventListener("submit", submitModal);
  document.getElementById("modal-cancel").addEventListener("click", closeModal);
  document.getElementById("modal-overlay").addEventListener("click", (e) => {
    if (e.target === e.currentTarget) closeModal();
  });

  (async () => {
    await loadRegistry();
    await loadRemotes();
    await loadProjects();
    await refreshView();
    await wireSseListeners();
    await subscribeStream();
  })();
}

init();
