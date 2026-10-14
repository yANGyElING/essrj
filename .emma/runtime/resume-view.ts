import { Input, matchesKey, truncateToWidth, wrapTextWithAnsi, type Focusable, type TUI } from "@earendil-works/pi-tui";
import type { Theme } from "@earendil-works/pi-coding-agent";

export type ResumeChoice = { action: "continue" | "open" | "cancel" } | { action: "custom"; text: string };
export type ResumeViewData = { title: string; directory: string; status: string; canContinue: boolean; canOpen: boolean; source: string };

export class ResumeView implements Focusable {
  private input = new Input();
  private focus = 0;
  private hasFocus = false;
  private error = "";
  private finished = false;
  private actions: Array<{ label: string; action: "continue" | "open" }>;

  constructor(private tui: TUI, private theme: Theme, private data: ResumeViewData, private done: (choice: ResumeChoice) => void) {
    this.actions = [...(data.canContinue ? [{ label: "继续", action: "continue" as const }] : []), ...(data.canOpen ? [{ label: "仅打开", action: "open" as const }] : [])];
    this.input.onSubmit = (text) => {
      if (!text.trim()) { this.error = "请输入要求，或 Tab 选择继续 / 仅打开。"; this.tui.requestRender(); return; }
      if (Array.from(text).length > 4000) { this.error = "要求最多 4,000 字符。"; this.tui.requestRender(); return; }
      this.finish({ action: "custom", text });
    };
  }
  get focused() { return this.hasFocus; }
  set focused(value: boolean) { this.hasFocus = value; this.input.focused = value && this.focus === this.actions.length; }
  private finish(choice: ResumeChoice) { if (this.finished) return; this.finished = true; this.done(choice); }
  handleInput(data: string) {
    if (matchesKey(data, "escape") || matchesKey(data, "ctrl+c")) { this.finish({ action: "cancel" }); return; }
    if (matchesKey(data, "tab") || matchesKey(data, "shift+tab")) {
      const direction = matchesKey(data, "shift+tab") ? -1 : 1;
      this.focus = (this.focus + direction + this.actions.length + 1) % (this.actions.length + 1);
    } else if (this.focus < this.actions.length && matchesKey(data, "return")) {
      this.finish({ action: this.actions[this.focus].action }); return;
    } else {
      this.focus = this.actions.length;
      this.error = "";
      this.input.handleInput(data);
    }
    this.input.focused = this.hasFocus && this.focus === this.actions.length;
    this.tui.requestRender();
  }
  render(width: number): string[] {
    const inner = Math.max(1, width - 4);
    const line = (text: string) => "  " + truncateToWidth(text, inner, "…", true);
    const task = this.data.directory.replace(/\\/g, "/").split("/").pop() || this.data.directory;
    const inputLines = this.input.render(inner).map(text => this.focus === this.actions.length ? text : text.replace(/\x1b\[(?:7|27)m/g, ""));
    return [
      line(this.theme.fg("accent", "Emma · 继续任务")),
      ...wrapTextWithAnsi(this.data.title, inner).map(line),
      ...wrapTextWithAnsi("任务：" + task, inner).map(line),
      line("状态：" + this.data.status),
      ...wrapTextWithAnsi(this.data.source, inner).map(line), "",
      ...this.actions.map((action, i) => line(this.theme.fg(this.focus === i ? "accent" : "text", `${this.focus === i ? "❯" : " "} [ ${action.label} ]`))),
      "", line(this.focus === this.actions.length ? "❯ 输入要求（Enter 提交）：" : "或直接输入你的要求："),
      ...inputLines.map(line),
      ...(this.error ? [line(this.theme.fg("error", this.error))] : []),
      line(this.theme.fg("dim", "Tab 切换 · Enter 确认 · Esc 仅保留会话")),
    ].map(text => this.theme.bg("customMessageBg", this.theme.fg("customMessageText", text)));

  }
  invalidate() { this.input.invalidate(); }
}
