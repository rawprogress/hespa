import { useEffect, useMemo, useState } from "react";
import { AlertCircle, Check, KeyRound, Loader2, RefreshCw, Search } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useHespa } from "@/lib/store";
import {
  OPENCODE_PRESET,
  capabilityHint,
  endpointHost,
  filterModels,
  lacksTools,
  modelLabel,
  normalizeBaseUrl,
} from "@/lib/endpoint";
import { acpPresets } from "@/lib/acp";

/** Base URL, API key and searchable model picker of an OpenAI-compatible endpoint bot. */
export function EndpointBotFields({
  baseUrl,
  onBaseUrl,
  apiKey,
  onApiKey,
  model,
  onModel,
  botId,
  keyLabel,
  clearKey,
  onClearKey,
}: {
  baseUrl: string;
  onBaseUrl: (v: string) => void;
  apiKey: string;
  onApiKey: (v: string) => void;
  model: string;
  onModel: (v: string) => void;
  /** Edit mode: the bot whose stored key is used when no new key is typed. */
  botId?: string | null;
  /** Edit mode: masked source of the current key. */
  keyLabel?: string | null;
  clearKey?: boolean;
  onClearKey?: (v: boolean) => void;
}) {
  const { endpointModels, requestEndpointModels, engines } = useHespa();
  const [query, setQuery] = useState("");
  const normalized = normalizeBaseUrl(baseUrl);
  const urlError = baseUrl.trim() && "error" in normalized ? normalized.error : null;
  const url = "url" in normalized ? normalized.url : "";
  const listForUrl = endpointModels.baseUrl === url;
  const models = useMemo(
    () => (listForUrl ? endpointModels.models : []),
    [listForUrl, endpointModels.models]
  );
  const filtered = useMemo(() => filterModels(models, query), [models, query]);
  const selected = models.find((m) => m.id === model.trim()) || null;
  const noTools = models.filter(lacksTools).length;
  const opencode = acpPresets(engines).find((p) => p.name === OPENCODE_PRESET);

  const load = (refresh: boolean) => {
    if (!url) return;
    requestEndpointModels({ baseUrl: url, apiKey: apiKey || null, botId: botId || null, refresh });
  };

  // Edit mode: list the bot's endpoint right away (uses its stored key).
  useEffect(() => {
    if (botId && url && endpointModels.baseUrl !== url) load(false);
    // Only when the dialog opens for a bot.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- runs once per opened bot
  }, [botId]);

  return (
    <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
      {opencode && !opencode.available && (
        <div className="flex items-start gap-2 rounded-md border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-600 dark:text-amber-400">
          <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span>
            Endpoint bots run on OpenCode, which is not on PATH. Install it (opencode.ai), then run{" "}
            <code className="font-mono">hespa doctor</code>.
          </span>
        </div>
      )}
      <div className="space-y-1">
        <label className="text-xs font-medium">Base URL</label>
        <Input
          required
          value={baseUrl}
          onChange={(e) => onBaseUrl(e.target.value)}
          onBlur={() => url && url !== baseUrl.trim() && onBaseUrl(url)}
          placeholder="https://api.example.com/v1 · http://localhost:11434/v1"
          className="font-mono text-xs"
          autoComplete="off"
          spellCheck={false}
        />
        {urlError && <p className="text-[11px] text-destructive">{urlError}</p>}
      </div>
      <div className="space-y-1">
        <label className="flex items-center gap-1.5 text-xs font-medium">
          <KeyRound className="h-3.5 w-3.5 text-muted-foreground" />
          API key
        </label>
        <div className="flex gap-2">
          <Input
            type="password"
            value={apiKey}
            onChange={(e) => {
              onApiKey(e.target.value);
              if (e.target.value && onClearKey) onClearKey(false);
            }}
            placeholder={
              clearKey
                ? "removed on save (keyless endpoint)"
                : keyLabel
                  ? `${keyLabel} · type to replace`
                  : "optional for local servers"
            }
            className="font-mono text-xs"
            autoComplete="new-password"
            spellCheck={false}
          />
          {keyLabel && keyLabel !== "none" && onClearKey && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => {
                onApiKey("");
                onClearKey(!clearKey);
              }}
            >
              {clearKey ? "Keep key" : "Remove key"}
            </Button>
          )}
        </div>
        <p className="text-[11px] text-muted-foreground">
          Stored by the daemon in <code className="font-mono">secrets.env</code> (mode 0600) and only
          passed to the agent's environment. Never shown again.
        </p>
      </div>
      <div className="space-y-1.5">
        <div className="flex items-center justify-between gap-2">
          <label className="text-xs font-medium">Model</label>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 gap-1.5 text-xs"
            disabled={!url || endpointModels.loading}
            onClick={() => load(listForUrl && models.length > 0)}
          >
            {endpointModels.loading && listForUrl ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <RefreshCw className="h-3.5 w-3.5" />
            )}
            {models.length > 0 ? "Refresh" : "Load models"}
          </Button>
        </div>
        <div className="relative">
          <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={models.length > 0 ? `Search ${models.length} models…` : "Search models…"}
            className="pl-8 text-xs"
            aria-label="Search models"
          />
        </div>
        {listForUrl && endpointModels.error && (
          <p className="text-[11px] text-destructive">{endpointModels.error}</p>
        )}
        {models.length > 0 && (
          <p className="text-[11px] text-muted-foreground">
            {models.length} models at {endpointHost(url)}
            {endpointModels.cached ? " (cached)" : ""}
            {noTools > 0 && (
              <span className="text-amber-600 dark:text-amber-400">
                {" "}
                · {noTools} without tool calling
              </span>
            )}
          </p>
        )}
        {models.length > 0 && (
          <div
            role="listbox"
            aria-label="Endpoint models"
            className="max-h-56 overflow-y-auto rounded-md border border-border bg-background"
          >
            {filtered.map((m) => {
              const active = m.id === model.trim();
              return (
                <button
                  type="button"
                  role="option"
                  aria-selected={active}
                  key={m.id}
                  onClick={() => onModel(m.id)}
                  className={`flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-xs hover:bg-muted/60 ${
                    active ? "bg-muted" : ""
                  }`}
                >
                  <span className="w-3.5 shrink-0">
                    {active && <Check className="h-3.5 w-3.5" />}
                  </span>
                  <span className="min-w-0 flex-1 truncate font-mono">{m.id}</span>
                  {m.name && m.name !== m.id && (
                    <span className="hidden max-w-[35%] truncate text-muted-foreground sm:inline">
                      {modelLabel(m)}
                    </span>
                  )}
                  <span
                    className={`shrink-0 text-[11px] ${
                      lacksTools(m) ? "text-amber-600 dark:text-amber-400" : "text-muted-foreground"
                    }`}
                  >
                    {capabilityHint(m)}
                  </span>
                </button>
              );
            })}
            {filtered.length === 0 && query.trim() && (
              <button
                type="button"
                onClick={() => onModel(query.trim())}
                className="w-full px-2.5 py-1.5 text-left text-xs text-muted-foreground hover:bg-muted/60"
              >
                No match: use <code className="font-mono">{query.trim()}</code> as the model id
              </button>
            )}
          </div>
        )}
        <Input
          value={model}
          onChange={(e) => onModel(e.target.value)}
          placeholder="model id (pick above or type)"
          className="font-mono text-xs"
          aria-label="Model id"
          spellCheck={false}
        />
        {selected && lacksTools(selected) && (
          <p className="flex items-center gap-1.5 text-[11px] text-amber-600 dark:text-amber-400">
            <AlertCircle className="h-3.5 w-3.5" />
            This model cannot call tools: agent turns need tool calling.
          </p>
        )}
      </div>
    </div>
  );
}
