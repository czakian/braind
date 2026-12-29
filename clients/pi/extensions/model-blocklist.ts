/**
 * model-blocklist — pi extension for hiding unwanted models from the model picker.
 *
 * Maintains a persistent blocklist in `~/.pi/agent/model-blocklist.json`
 * (honoring `PI_CODING_AGENT_DIR`) and filters `ModelRuntime.getAvailableSnapshot()`
 * so `/model`, `Ctrl+L`, `Ctrl+P` cycling, and `/settings` default-model selection
 * only show unblocked models, while `find()` / `getModel()` remain untouched for
 * subagents, resumed sessions, and explicit `--model` flags.
 *
 * Commands:
 *   /model-blocklist                  Interactive TUI to toggle blocked models
 *   /model-blocklist add <pattern..>  Block exact `provider/id`, `id`, or glob (`openrouter/*`, `*haiku*`)
 *   /model-blocklist remove <pat..>   Unblock pattern(s) (aliases: rm, del, unblock)
 *   /model-blocklist list             Show active blocklist patterns (alias: ls)
 *   /model-blocklist clear            Remove all blocklist entries
 *   /model-blocklist toggle           Temporarily pause/resume filtering for this session
 *   /model-blocklist pause | resume   Pause or resume filtering for this session
 */

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import {
	Container,
	type Focusable,
	fuzzyFilter,
	getSelectPageIndex,
	Input,
	matchesKey,
	Spacer,
	Text,
	type TUI,
} from "@earendil-works/pi-tui";

interface ModelLike {
	provider: string;
	id: string;
	name?: string;
	label?: string;
}

interface ModelRuntimeLike {
	getAvailableSnapshot(): readonly ModelLike[];
	[ORIG_SNAPSHOT_SYM]?: () => readonly ModelLike[];
}

interface BlocklistFile {
	blocked: string[];
}

const ORIG_SNAPSHOT_SYM = Symbol.for("braind.pi.modelBlocklist.origGetAvailableSnapshot");
const MAX_VISIBLE = 12;

function getAgentDir(): string {
	const envDir = process.env.PI_CODING_AGENT_DIR;
	if (envDir && envDir.trim()) {
		if (envDir === "~") return os.homedir();
		if (envDir.startsWith("~/")) return path.join(os.homedir(), envDir.slice(2));
		return path.resolve(envDir);
	}
	return path.join(os.homedir(), ".pi", "agent");
}

function getBlocklistPath(): string {
	return path.join(getAgentDir(), "model-blocklist.json");
}

function normalizePatterns(patterns: unknown): string[] {
	if (!Array.isArray(patterns)) return [];
	const seen = new Set<string>();
	const out: string[] = [];
	for (const entry of patterns) {
		if (typeof entry !== "string") continue;
		const trimmed = entry.trim();
		if (!trimmed) continue;
		const key = trimmed.toLowerCase();
		if (seen.has(key)) continue;
		seen.add(key);
		out.push(trimmed);
	}
	out.sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" }));
	return out;
}

function loadBlocklist(): string[] {
	const filePath = getBlocklistPath();
	try {
		if (!fs.existsSync(filePath)) return [];
		const raw = fs.readFileSync(filePath, "utf-8");
		if (!raw.trim()) return [];
		const parsed = JSON.parse(raw) as unknown;
		if (Array.isArray(parsed)) return normalizePatterns(parsed);
		if (parsed && typeof parsed === "object" && "blocked" in parsed) {
			return normalizePatterns((parsed as BlocklistFile).blocked);
		}
		return [];
	} catch {
		return [];
	}
}

function saveBlocklist(patterns: string[]): string[] {
	const normalized = normalizePatterns(patterns);
	const filePath = getBlocklistPath();
	fs.mkdirSync(path.dirname(filePath), { recursive: true });
	const payload: BlocklistFile = { blocked: normalized };
	fs.writeFileSync(filePath, `${JSON.stringify(payload, null, 2)}\n`, "utf-8");
	return normalized;
}

function globToRegExp(pattern: string): RegExp {
	let regex = "^";
	for (let i = 0; i < pattern.length; i++) {
		const ch = pattern[i];
		if (ch === "*") {
			regex += ".*";
		} else if (ch === "?") {
			regex += ".";
		} else if ("\\^$.|+()[]{}".includes(ch)) {
			regex += `\\${ch}`;
		} else {
			regex += ch;
		}
	}
	regex += "$";
	return new RegExp(regex, "i");
}

function matchesPattern(model: Pick<ModelLike, "provider" | "id">, pattern: string): boolean {
	const trimmed = pattern.trim();
	if (!trimmed) return false;
	const full = `${model.provider}/${model.id}`;
	if (trimmed.includes("*") || trimmed.includes("?")) {
		const re = globToRegExp(trimmed);
		return re.test(full) || re.test(model.id);
	}
	const lower = trimmed.toLowerCase();
	return full.toLowerCase() === lower || model.id.toLowerCase() === lower;
}

function findMatchingPattern(model: Pick<ModelLike, "provider" | "id">, patterns: readonly string[]): string | undefined {
	const fullLower = `${model.provider}/${model.id}`.toLowerCase();
	// Prefer exact provider/id match first so UI knows whether it can be toggled directly.
	for (const p of patterns) {
		if (p.toLowerCase() === fullLower) return p;
	}
	for (const p of patterns) {
		if (matchesPattern(model, p)) return p;
	}
	return undefined;
}

function getModelRuntime(ctx: ExtensionContext): ModelRuntimeLike | undefined {
	const registry = ctx.modelRegistry as unknown as { runtime?: ModelRuntimeLike } | undefined;
	const runtime = registry?.runtime;
	if (!runtime || typeof runtime.getAvailableSnapshot !== "function") return undefined;
	return runtime;
}

function getUnfilteredAvailable(runtime: ModelRuntimeLike): readonly ModelLike[] {
	const orig = runtime[ORIG_SNAPSHOT_SYM];
	return orig ? orig.call(runtime) : runtime.getAvailableSnapshot();
}

type ViewScope = "all" | "blocked" | "visible";

interface BlocklistItem {
	model: ModelLike;
	fullId: string;
	matchedPattern?: string;
	isExactBlocked: boolean;
}

class BlocklistSelectorComponent extends Container implements Focusable {
	readonly capturesViewportInput = true;
	private _focused = false;
	get focused(): boolean {
		return this._focused;
	}
	set focused(value: boolean) {
		this._focused = value;
		this.searchInput.focused = value;
	}

	private searchInput: Input;
	private listContainer: Container;
	private headerText: Text;
	private scopeText: Text;
	private statusText: Text;
	private viewScope: ViewScope = "all";
	private selectedIndex = 0;
	private filteredItems: BlocklistItem[] = [];
	private allModels: readonly ModelLike[];

	constructor(
		private tui: TUI,
		private theme: { fg: (color: string, text: string) => string; bold: (text: string) => string },
		private keybindings: { matches: (data: string, action: string) => boolean },
		private getPatterns: () => string[],
		private setPatterns: (next: string[]) => void,
		private isPaused: () => boolean,
		allModels: readonly ModelLike[],
		private done: () => void,
	) {
		super();
		this.allModels = [...allModels].sort((a, b) => {
			const p = a.provider.localeCompare(b.provider);
			return p !== 0 ? p : a.id.localeCompare(b.id);
		});

		const border = () => this.theme.fg("border", "─".repeat(Math.max(20, (this.tui.terminal?.columns ?? 80) - 2)));
		this.addChild(new Text(border(), 0, 0));
		this.addChild(new Spacer(1));

		this.headerText = new Text("", 0, 0);
		this.addChild(this.headerText);
		this.scopeText = new Text("", 0, 0);
		this.addChild(this.scopeText);
		this.addChild(new Spacer(1));

		this.searchInput = new Input();
		this.searchInput.onSubmit = () => {
			this.toggleSelected();
		};
		this.addChild(this.searchInput);
		this.addChild(new Spacer(1));

		this.listContainer = new Container();
		this.addChild(this.listContainer);
		this.addChild(new Spacer(1));

		this.statusText = new Text("", 0, 0);
		this.addChild(this.statusText);
		this.addChild(
			new Text(
				this.theme.fg(
					"dim",
					"  Space/Enter: toggle block · Tab: filter (all/blocked/visible) · Esc: close",
				),
				0,
				0,
			),
		);
		this.addChild(new Text(border(), 0, 0));

		this.refreshItems();
		this.tui.requestRender();
	}

	private buildItems(): BlocklistItem[] {
		const patterns = this.getPatterns();
		const items: BlocklistItem[] = [];
		for (const model of this.allModels) {
			const fullId = `${model.provider}/${model.id}`;
			const matchedPattern = findMatchingPattern(model, patterns);
			const isExactBlocked = matchedPattern !== undefined && matchedPattern.toLowerCase() === fullId.toLowerCase();
			if (this.viewScope === "blocked" && !matchedPattern) continue;
			if (this.viewScope === "visible" && matchedPattern) continue;
			items.push({ model, fullId, matchedPattern, isExactBlocked });
		}
		return items;
	}

	private refreshItems(preferredFullId?: string): void {
		const patterns = this.getPatterns();
		const blockedCount = this.allModels.filter((m) => findMatchingPattern(m, patterns) !== undefined).length;
		const pauseNote = this.isPaused() ? this.theme.fg("warning", " [PAUSED]") : "";
		this.headerText.setText(
			`${this.theme.bold(this.theme.fg("accent", "Model Blocklist"))}${pauseNote}  ${this.theme.fg(
				"muted",
				`(${blockedCount}/${this.allModels.length} models hidden, ${patterns.length} pattern${patterns.length === 1 ? "" : "s"})`,
			)}`,
		);

		const label = (s: ViewScope) =>
			this.viewScope === s ? this.theme.fg("accent", s) : this.theme.fg("muted", s);
		this.scopeText.setText(
			`${this.theme.fg("muted", "View: ")}${label("all")}${this.theme.fg("muted", " | ")}${label(
				"blocked",
			)}${this.theme.fg("muted", " | ")}${label("visible")}`,
		);

		const baseItems = this.buildItems();
		const query = this.searchInput.getValue().trim();
		if (query) {
			this.filteredItems = fuzzyFilter(
				baseItems,
				query,
				(item) => `${item.fullId} ${item.model.name ?? ""}`,
			);
		} else {
			this.filteredItems = baseItems;
		}

		if (preferredFullId) {
			const idx = this.filteredItems.findIndex((item) => item.fullId === preferredFullId);
			this.selectedIndex = idx >= 0 ? idx : Math.min(this.selectedIndex, Math.max(0, this.filteredItems.length - 1));
		} else {
			this.selectedIndex = Math.min(this.selectedIndex, Math.max(0, this.filteredItems.length - 1));
		}
		this.renderList();
	}

	private renderList(): void {
		this.listContainer.clear();
		if (this.filteredItems.length === 0) {
			this.listContainer.addChild(new Text(this.theme.fg("muted", "  No matching models"), 0, 0));
			return;
		}

		const startIndex = Math.max(
			0,
			Math.min(this.selectedIndex - Math.floor(MAX_VISIBLE / 2), this.filteredItems.length - MAX_VISIBLE),
		);
		const endIndex = Math.min(startIndex + MAX_VISIBLE, this.filteredItems.length);

		for (let i = startIndex; i < endIndex; i++) {
			const item = this.filteredItems[i];
			if (!item) continue;
			const isSelected = i === this.selectedIndex;
			const cursor = isSelected ? this.theme.fg("accent", "→ ") : "  ";
			const badge = item.matchedPattern
				? this.theme.fg("error", "[blocked]")
				: this.theme.fg("success", "[visible]");
			const idText = isSelected ? this.theme.fg("accent", item.model.id) : item.model.id;
			const providerText = this.theme.fg("muted", `[${item.model.provider}]`);
			const viaPattern =
				item.matchedPattern && !item.isExactBlocked
					? this.theme.fg("warning", ` (via ${item.matchedPattern})`)
					: "";
			this.listContainer.addChild(new Text(`${cursor}${badge} ${idText} ${providerText}${viaPattern}`, 0, 0));
		}

		if (startIndex > 0 || endIndex < this.filteredItems.length) {
			this.listContainer.addChild(
				new Text(this.theme.fg("muted", `  (${this.selectedIndex + 1}/${this.filteredItems.length})`), 0, 0),
			);
		}
	}

	private toggleSelected(): void {
		const item = this.filteredItems[this.selectedIndex];
		if (!item) return;

		const patterns = this.getPatterns();
		if (item.isExactBlocked) {
			const target = item.fullId.toLowerCase();
			const next = patterns.filter((p) => p.toLowerCase() !== target);
			this.setPatterns(next);
			this.statusText.setText(this.theme.fg("success", `  Unblocked ${item.fullId}`));
		} else if (item.matchedPattern) {
			this.statusText.setText(
				this.theme.fg(
					"warning",
					`  ${item.fullId} is blocked by pattern "${item.matchedPattern}" — use /model-blocklist remove ${item.matchedPattern}`,
				),
			);
		} else {
			this.setPatterns([...patterns, item.fullId]);
			this.statusText.setText(this.theme.fg("muted", `  Blocked ${item.fullId}`));
		}

		this.refreshItems(item.fullId);
		this.tui.requestRender();
	}

	handleInput(keyData: string): void {
		const kb = this.keybindings as unknown as Parameters<typeof getSelectPageIndex>[0] & {
			matches: (data: string, action: string) => boolean;
		};
		const pageIndex = getSelectPageIndex(kb, keyData, this.selectedIndex, this.filteredItems.length, MAX_VISIBLE);

		if (kb.matches(keyData, "tui.input.tab")) {
			const order: ViewScope[] = ["all", "blocked", "visible"];
			this.viewScope = order[(order.indexOf(this.viewScope) + 1) % order.length];
			this.selectedIndex = 0;
			this.refreshItems();
			this.tui.requestRender();
			return;
		}
		if (kb.matches(keyData, "tui.select.up")) {
			if (this.filteredItems.length === 0) return;
			this.selectedIndex = this.selectedIndex === 0 ? this.filteredItems.length - 1 : this.selectedIndex - 1;
			this.renderList();
			this.tui.requestRender();
			return;
		}
		if (kb.matches(keyData, "tui.select.down")) {
			if (this.filteredItems.length === 0) return;
			this.selectedIndex = this.selectedIndex === this.filteredItems.length - 1 ? 0 : this.selectedIndex + 1;
			this.renderList();
			this.tui.requestRender();
			return;
		}
		if (pageIndex !== undefined) {
			if (this.filteredItems.length === 0) return;
			this.selectedIndex = pageIndex;
			this.renderList();
			this.tui.requestRender();
			return;
		}
		if (matchesKey(keyData, "space") || kb.matches(keyData, "tui.select.confirm")) {
			this.toggleSelected();
			return;
		}
		if (kb.matches(keyData, "tui.select.cancel")) {
			this.done();
			return;
		}

		const prev = this.searchInput.getValue();
		this.searchInput.handleInput(keyData);
		if (this.searchInput.getValue() !== prev) {
			this.selectedIndex = 0;
			this.refreshItems();
			this.tui.requestRender();
		}
	}
}

export default function (pi: ExtensionAPI) {
	let blockedPatterns = loadBlocklist();
	let paused = false;

	const installFilter = (ctx: ExtensionContext) => {
		try {
			const runtime = getModelRuntime(ctx);
			if (!runtime) return;
			if (!runtime[ORIG_SNAPSHOT_SYM]) {
				runtime[ORIG_SNAPSHOT_SYM] = runtime.getAvailableSnapshot;
			}
			const orig = runtime[ORIG_SNAPSHOT_SYM];
			runtime.getAvailableSnapshot = function () {
				const all = orig.call(this);
				if (paused || blockedPatterns.length === 0) return all;
				return all.filter((model) => !blockedPatterns.some((pattern) => matchesPattern(model, pattern)));
			};
		} catch {
			// Fail-open: never break session start if runtime internals differ.
		}
	};

	pi.on("session_start", async (_event, ctx) => {
		blockedPatterns = loadBlocklist();
		installFilter(ctx);
	});

	pi.registerCommand("model-blocklist", {
		description: "Manage models hidden from the /model picker",
		getArgumentCompletions(prefix: string) {
			const subcommands = ["add", "remove", "list", "clear", "toggle", "pause", "resume", "help"];
			const trimmed = prefix.trimStart();
			if (!trimmed.includes(" ")) {
				return subcommands
					.filter((cmd) => cmd.startsWith(trimmed))
					.map((cmd) => ({ value: cmd, label: cmd }));
			}
			return null;
		},
		handler: async (args, ctx) => {
			blockedPatterns = loadBlocklist();
			installFilter(ctx);

			const tokens = args.trim().split(/\s+/).filter(Boolean);
			const sub = tokens[0]?.toLowerCase();
			const rest = tokens.slice(1);

			if (!sub) {
				if (!ctx.hasUI) {
					ctx.ui.notify(
						`Model blocklist (${blockedPatterns.length} patterns): ${blockedPatterns.join(", ") || "(empty)"}`,
						"info",
					);
					return;
				}
				const runtime = getModelRuntime(ctx);
				const allModels = runtime ? getUnfilteredAvailable(runtime) : ctx.modelRegistry.getAvailable();
				await ctx.ui.custom<void>((tui, theme, keybindings, done) => {
					return new BlocklistSelectorComponent(
						tui,
						theme,
						keybindings,
						() => blockedPatterns,
						(next) => {
							blockedPatterns = saveBlocklist(next);
						},
						() => paused,
						allModels,
						() => done(),
					);
				});
				return;
			}

			if (sub === "add") {
				if (rest.length === 0) {
					ctx.ui.notify("Usage: /model-blocklist add <pattern...>", "warning");
					return;
				}
				blockedPatterns = saveBlocklist([...blockedPatterns, ...rest]);
				const runtime = getModelRuntime(ctx);
				const all = runtime ? getUnfilteredAvailable(runtime) : [];
				const matched = all.filter((m) => rest.some((p) => matchesPattern(m, p))).length;
				ctx.ui.notify(
					`Added ${rest.length} pattern(s) to model blocklist (${matched} available model(s) matched). Saved to ${getBlocklistPath()}`,
					"info",
				);
				return;
			}

			if (sub === "remove" || sub === "rm" || sub === "del" || sub === "unblock") {
				if (rest.length === 0) {
					ctx.ui.notify("Usage: /model-blocklist remove <pattern...>", "warning");
					return;
				}
				const toRemove = new Set(rest.map((r) => r.toLowerCase()));
				const before = blockedPatterns.length;
				blockedPatterns = saveBlocklist(blockedPatterns.filter((p) => !toRemove.has(p.toLowerCase())));
				const removed = before - blockedPatterns.length;
				ctx.ui.notify(`Removed ${removed} pattern(s) from model blocklist.`, "info");
				return;
			}

			if (sub === "list" || sub === "ls") {
				if (blockedPatterns.length === 0) {
					ctx.ui.notify(`Model blocklist is empty (${getBlocklistPath()}).`, "info");
					return;
				}
				const runtime = getModelRuntime(ctx);
				const all = runtime ? getUnfilteredAvailable(runtime) : [];
				const hiddenCount = all.filter((m) => blockedPatterns.some((p) => matchesPattern(m, p))).length;
				const status = paused ? " [PAUSED]" : "";
				ctx.ui.notify(
					`Model blocklist${status} (${blockedPatterns.length} patterns, hiding ${hiddenCount}/${all.length} models):\n` +
						blockedPatterns.map((p) => `  - ${p}`).join("\n"),
					"info",
				);
				return;
			}

			if (sub === "clear") {
				blockedPatterns = saveBlocklist([]);
				ctx.ui.notify("Cleared model blocklist.", "info");
				return;
			}

			if (sub === "pause") {
				paused = true;
				ctx.ui.notify("Model blocklist paused for this session (all models visible).", "info");
				return;
			}

			if (sub === "resume") {
				paused = false;
				ctx.ui.notify("Model blocklist resumed.", "info");
				return;
			}

			if (sub === "toggle") {
				paused = !paused;
				ctx.ui.notify(
					paused ? "Model blocklist paused for this session (all models visible)." : "Model blocklist resumed.",
					"info",
				);
				return;
			}

			ctx.ui.notify(
				[
					"Usage: /model-blocklist [subcommand]",
					"  (no args)           Open interactive blocklist editor",
					"  add <pattern...>    Block provider/id, id, or glob (e.g. openrouter/* *haiku*)",
					"  remove <pattern..>  Unblock pattern(s) (aliases: rm, del, unblock)",
					"  list                Show blocked patterns (alias: ls)",
					"  clear               Remove all blocked patterns",
					"  toggle|pause|resume Temporarily show/hide blocked models this session",
				].join("\n"),
				"info",
			);
		},
	});
}
