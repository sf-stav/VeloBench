import { Component, OnInit, AfterViewChecked, ElementRef, ViewChild, computed, signal, effect } from '@angular/core';
import { RouterOutlet, RouterLink, RouterLinkActive, Router } from '@angular/router';
import { FormsModule } from '@angular/forms';
import { SettingsService, modelUid } from './services/settings.service';
import { ChatSessionService } from './services/chat-session.service';
import { ApiService } from './services/api.service';
import { TestDef, ModelConfig } from './types';

interface NavItem {
  path: string;
  label: string;
  icon: string;
}

@Component({
  selector: 'app-root',
  imports: [RouterOutlet, RouterLink, RouterLinkActive, FormsModule],
  templateUrl: './app.component.html',
  styleUrl: './app.component.css',
})
export class AppComponent implements OnInit, AfterViewChecked {
  /** The topbar model select; kept in sync imperatively because a one-way
   *  [value] binding on a <select> does not reliably revert the DOM. */
  @ViewChild('configSelect') private configSelect?: ElementRef<HTMLSelectElement>;
  nav: NavItem[] = [
    { path: '/chat', label: 'Chat', icon: '💬' },
    { path: '/sessions', label: 'Sessions', icon: '🗂' },
    { path: '/tests', label: 'Tests', icon: '🧪' },
    { path: '/runner', label: 'Runner', icon: '⚡' },
    { path: '/telemetry', label: 'Telemetry', icon: '📡' },
    { path: '/comparisons', label: 'Compare', icon: '⇄' },
    { path: '/settings', label: 'Settings', icon: '⚙' },
  ];

  readonly active = computed(() => {
    const p = this.settingsService.activeProvider();
    return p ? (this.settingsService.activeModel()?.id || 'pick model') : 'no server';
  });

  readonly providerName = computed(() => this.settingsService.activeProvider()?.name || '—');
  readonly configs = computed(() => this.settingsService.availableConfigs());
  readonly currentConfigKey = computed(() => this.settingsService.currentConfigKey());

  /** Phone-width navigation drawer (< 700px): off-canvas sidebar. Opening is
   *  always an explicit tap; any navigation or backdrop tap closes it. */
  readonly navOpen = signal(false);
  toggleNav(): void {
    this.navOpen.update((v) => !v);
  }
  closeNav(): void {
    this.navOpen.set(false);
  }

  /** True when the route matches a nav path (for aria-current). */
  isActive(path: string): boolean {
    return this.router.isActive(path, { paths: 'exact', fragment: 'ignored', matrixParams: 'ignored', queryParams: 'ignored' });
  }

  /** Favorite tests for the top-bar dropdown (built-ins and user tests). */
  readonly favs = signal<TestDef[]>([]);
  favSel = '';
  /** True while the reload button's /models probe is in flight. */
  readonly reloading = signal(false);

  constructor(
    public settingsService: SettingsService,
    private session: ChatSessionService,
    private api: ApiService,
    private router: Router,
  ) {
    // Keep the topbar selection aligned with the model the engine is ACTUALLY
    // serving: whenever the active PROVIDER changes (app load, topbar switch,
    // Settings "Use"), if a saved model under that provider matches the served
    // /models id 100%, select it — a session override, no confirmation. A
    // same-provider manual model pick keeps the same provider reference, so it
    // does not re-fire and is left untouched.
    effect(() => {
      const p = this.settingsService.activeProvider();
      if (p) void this.settingsService.alignSelectionToServedModel();
    });
  }

  /** Telemetry receiver indicator (topbar): green when listening, a
   *  "client" badge when an engine POSTed within the last 30 s. */
  readonly telEnabled = signal(false);
  readonly telConnected = signal(false);
  private telTimer: ReturnType<typeof setInterval> | null = null;

  ngOnInit(): void {
    this.settingsService.load();
    void this.refreshFavs();
    this.telTimer = setInterval(() => void this.refreshTelemetry(), 5000);
    void this.refreshTelemetry();
  }

  private async refreshTelemetry(): Promise<void> {
    try {
      const st = await this.api.getTelemetryState();
      this.telEnabled.set(!!st?.config?.enabled);
      this.telConnected.set(!!st?.clientConnected);
    } catch {
      this.telEnabled.set(false);
      this.telConnected.set(false);
    }
  }

  ngOnDestroy(): void {
    if (this.telTimer) clearInterval(this.telTimer);
  }

  /** Re-read the test list so freshly starred tests appear without a reload. */
  async refreshFavs(): Promise<void> {
    try {
      const all: TestDef[] = await this.api.getTests();
      this.favs.set(all.filter((t) => t.favorite));
    } catch { /* server momentarily unreachable */ }
  }

  /** Launch the selected favorite: stream it live on the Chat screen. */
  async runFavorite(): Promise<void> {
    const t = this.favs().find((x) => x.id === this.favSel);
    if (!t) return;
    const started = await this.session.testStart(t);
    if (!started) {
      alert(
        this.session.streaming()
          ? 'A stream is still in progress on the Chat screen — stop it (or let it finish) before running a test.'
          : 'A test run is already active on the Chat screen — stop or close it before starting another.',
      );
      return;
    }
    this.favSel = '';
    void this.router.navigate(['/chat']);
  }

  /** Keep the select's DOM value in sync with the effective config. */
  ngAfterViewChecked(): void {
    const sel = this.configSelect?.nativeElement;
    const key = this.currentConfigKey();
    if (sel && key && sel.value !== key) sel.value = key;
  }

  async onConfigChange(ev: Event): Promise<void> {
    const sel = ev.target as HTMLSelectElement;
    const [providerId, modelId] = (sel.value || '').split('::');
    if (!providerId || !modelId) return;
    // Rule: ask, then clear the chat/session/stats and select the chosen model.
    if (this.session.messages().length > 0 || this.session.sessionActive()) {
      const ok = window.confirm('Changing the model stops the session and clears the chat + stats. Continue?');
      if (!ok) { sel.value = this.settingsService.currentConfigKey(); return; }
    }
    // Session-only override: the chosen model becomes active, the persisted
    // default stays untouched so "New Chat" can snap back to it.
    this.settingsService.setSessionConfig(providerId, modelId);
    await this.session.newChat();
    // Re-selecting (even within the same provider) must still snap the model to
    // what the engine actually serves — the provider-ref effect only fires on a
    // provider change, so do it here for every explicit selection.
    void this.settingsService.alignSelectionToServedModel();
  }

  /** Topbar reload button: probe the active provider's /models. If the engine
   *  reports EXACTLY one model, select it (adding it to this provider's saved
   *  models first if it is not there yet, with defaults reasoning=on/low).
   *  Zero or multiple models (or a failed probe) → do nothing. */
  async reloadServedModel(): Promise<void> {
    const provider = this.settingsService.activeProvider();
    if (!provider) return;
    const providerId = provider.id;

    this.reloading.set(true);
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 10000);
    let r: { data?: Array<{ id: string }> } | null = null;
    try {
      r = await this.api.getModels(providerId, ctrl.signal);
    } catch {
      r = null; // engine unreachable → nothing to do
    } finally {
      clearTimeout(timer);
      this.reloading.set(false);
    }

    // Still the same provider, and exactly one served model?
    if (this.settingsService.activeProvider()?.id !== providerId) return;
    const data = r?.data ?? [];
    if (data.length !== 1) return;
    const served = data[0]?.id;
    if (!served) return;

    const cur = this.settingsService.settings().providers.find((x) => x.id === providerId);
    if (!cur) return;

    const existing = cur.models.find((m) => m.id === served);
    if (existing) {
      this.settingsService.setSessionConfig(providerId, modelUid(existing));
      return;
    }

    // Not saved under this provider yet: add it with the requested defaults.
    const mc: ModelConfig = {
      id: served,
      uid: `${served}-${Math.random().toString(36).slice(2, 8)}`,
      params: [],
      reasoning_enabled: true,
      reasoning_effort: 'low',
    };
    await this.settingsService.upsertModel(providerId, mc);
    // Re-resolve after the save (settings objects are rebuilt) and select it.
    const p2 = this.settingsService.settings().providers.find((x) => x.id === providerId);
    const added = p2?.models.find((m) => m.id === served);
    if (added) this.settingsService.setSessionConfig(providerId, modelUid(added));
  }
}
