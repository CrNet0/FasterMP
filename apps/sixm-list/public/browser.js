// Keep in step with larp-net's protocol version.
const PROTOCOL = 11;
const REFRESH_MS = 15_000;
const byId = (id) => document.getElementById(id);
const chosenTags = new Set();
const cards = new Map();
let servers = [];
let received = false;
let failed = false;
let loading = false;
let timer;
let lastRequest = -Infinity;
let toastTimer;
let previousOptions = "";

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

const occupancy = (s) => Number.isInteger(s.player_count)
  ? Math.max(s.players.length, Math.min(s.max_players, s.player_count))
  : s.players.length;

const joinLink = (s) => `sixm://join/${encodeURIComponent(s.join)}?fp=${s.fingerprint}`;
const command = (s) => `mod sixm join ${s.join} ${s.fingerprint}`;

function toast(message) {
  clearTimeout(toastTimer);
  byId("toast").textContent = message;
  toastTimer = setTimeout(() => { byId("toast").textContent = ""; }, 3000);
}

function serverCard(s) {
  const card = element("article", "server");
  const head = element("div", "server-head");
  const info = element("div");
  info.append(element("h3", "", s.name));
  if (s.description) info.append(element("p", "desc", s.description));
  info.append(element("div", "meta", [`Protocol ${s.version}`, ...s.tags].join("  ·  ")));
  if (s.version !== PROTOCOL) {
    info.append(element("div", "warn", `Requires a protocol ${s.version} game. Current release uses ${PROTOCOL}.`));
  }

  const count = occupancy(s);
  const population = element("div", "count", `${count} / ${s.max_players}`);
  population.append(element("small", "", count >= s.max_players ? "Players · full" : "Players"));

  const actions = element("div", "actions");
  const join = element("a", "button primary", "Join");
  join.href = joinLink(s);
  const copy = element("button", "button secondary", "Copy command");
  actions.append(join, copy);
  head.append(info, population, actions);

  const details = element("details");
  const fields = element("dl");
  const field = (label, value, code = false) => {
    const item = element("dd");
    item.append(element(code ? "code" : "span", "", value));
    fields.append(element("dt", "", label), item);
    return item;
  };
  const more = count - s.players.length;
  const names = s.players.join(", ");
  field("Players", names ? names + (more ? ` +${more} more` : "") : more ? "Names unavailable" : "No players yet");
  field("Online since", new Date(s.since * 1000).toLocaleString());
  field("Address", s.join, true);
  field("Certificate", s.fingerprint, true);
  const manual = field("Command", command(s), true);
  details.append(element("summary", "", "Server details"), fields);
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(command(s));
      toast("Join command copied");
    } catch {
      details.open = true;
      const range = document.createRange();
      range.selectNodeContents(manual);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      toast("Select Copy to copy the highlighted command");
    }
  });
  card.append(head, details);
  return card;
}

function filteredServers() {
  const query = byId("search").value.trim().toLowerCase();
  const protocol = byId("protocol").value;
  const order = byId("sort").value;
  return servers.filter((s) =>
    (!query || [s.name, s.description, ...s.tags, ...s.players].some((t) => t.toLowerCase().includes(query))) &&
    (!protocol || String(s.version) === protocol) &&
    (!byId("hideFull").checked || occupancy(s) < s.max_players) &&
    (!byId("hideEmpty").checked || occupancy(s) > 0) &&
    [...chosenTags].every((tag) => s.tags.includes(tag))
  ).sort((a, b) => {
    const name = a.name.localeCompare(b.name);
    switch (order) {
      case "az": return name;
      case "za": return -name;
      case "old": return a.since - b.since || name;
      case "new": return b.since - a.since || name;
      case "least": return occupancy(a) - occupancy(b) || name;
      default: return occupancy(b) - occupancy(a) || name;
    }
  });
}

function updateOptions() {
  const tags = [...new Set(servers.flatMap((s) => s.tags))].sort();
  const versions = [...new Set(servers.map((s) => s.version))].sort((a, b) => b - a);
  const signature = JSON.stringify([tags, versions]);
  if (signature === previousOptions) return;
  previousOptions = signature;
  for (const tag of chosenTags) if (!tags.includes(tag)) chosenTags.delete(tag);
  byId("tags").replaceChildren(...tags.map((tag) => {
    const button = element("button", "tag", tag);
    button.type = "button";
    button.setAttribute("aria-pressed", String(chosenTags.has(tag)));
    button.addEventListener("click", () => {
      if (chosenTags.has(tag)) chosenTags.delete(tag);
      else chosenTags.add(tag);
      button.setAttribute("aria-pressed", String(chosenTags.has(tag)));
      render();
    });
    return button;
  }));
  const protocol = byId("protocol");
  const selected = protocol.value;
  protocol.replaceChildren(new Option("All protocols", ""), ...versions.map((v) => new Option(String(v), String(v))));
  if (versions.some((v) => String(v) === selected)) protocol.value = selected;
}

function resetFilters() {
  byId("filters").reset();
  chosenTags.clear();
  for (const button of byId("tags").children) button.setAttribute("aria-pressed", "false");
  byId("search").focus();
  render();
}

function render() {
  const list = byId("list");
  const rows = filteredServers();
  if (received) {
    const players = servers.reduce((sum, s) => sum + occupancy(s), 0);
    byId("totals").textContent = `${rows.length} of ${servers.length} servers  ·  ${players} player${players === 1 ? "" : "s"} across all servers`;
  }
  if (!rows.length) {
    const state = element("div", "state");
    if (servers.length) {
      const clear = element("button", "button secondary", "Clear filters");
      clear.addEventListener("click", resetFilters);
      state.append(element("h3", "", "No matching servers"), element("p", "", "Try another search or clear your filters."), clear);
    } else if (failed) {
      state.append(element("h3", "", "Directory unavailable"), element("p", "", "Retry the connection or wait for the next refresh."));
    } else {
      state.append(element("h3", "", received ? "No servers online" : "Looking for servers…"));
      if (received) state.append(element("p", "", "Public servers appear here when their hosts list them."));
    }
    list.replaceChildren(state);
    return;
  }
  // Leave stable cards in place when a heartbeat only changes its timestamp.
  const nodes = rows.map((s) => {
    const signature = JSON.stringify([s.name, s.description, s.tags, s.version, s.since, s.players,
      occupancy(s), s.max_players, s.join, s.fingerprint]);
    let entry = cards.get(s.key);
    if (entry?.signature !== signature) {
      const node = serverCard(s);
      node.querySelector("details").open = entry?.node.querySelector("details").open ?? false;
      entry = { signature, node };
      cards.set(s.key, entry);
    }
    return entry.node;
  });
  const visible = new Set(nodes);
  for (const node of [...list.children]) if (!visible.has(node)) node.remove();
  nodes.forEach((node, i) => {
    if (list.children[i] !== node) list.insertBefore(node, list.children[i] ?? null);
  });
}

async function refresh() {
  if (loading || document.hidden) return;
  clearTimeout(timer);
  lastRequest = performance.now();
  loading = true;
  try {
    const response = await fetch("/api/servers", { cache: "no-store", signal: AbortSignal.timeout(12_000) });
    if (!response.ok) throw new Error("Directory unavailable");
    const data = await response.json();
    if (!Array.isArray(data?.servers)) throw new Error("Invalid server list");
    servers = data.servers;
    const keys = new Set(servers.map((s) => s.key));
    for (const key of cards.keys()) if (!keys.has(key)) cards.delete(key);
    received = true;
    failed = false;
    updateOptions();
  } catch {
    failed = true;
  } finally {
    loading = false;
    schedule();
  }
  byId("status").textContent = failed
    ? (received ? "Refresh failed · showing the last list" : "Connection failed")
    : "Live · refreshes every 15 s";
  byId("lamp").className = failed ? "lamp error" : "lamp live";
  byId("retry").hidden = !failed;
  render();
}

function schedule() {
  clearTimeout(timer);
  if (!document.hidden && !loading) {
    timer = setTimeout(refresh, Math.max(0, REFRESH_MS - (performance.now() - lastRequest)));
  }
}

byId("filters").addEventListener("submit", (event) => event.preventDefault());
byId("filters").addEventListener("input", render);
byId("retry").addEventListener("click", refresh);
document.addEventListener("visibilitychange", schedule);
schedule();
