import { type FormEvent, useEffect, useState } from 'react';
import { type SummaryProvider, type SummarySettings, setSummarySettings, summarySettings } from '../api';
import { attempt } from '../recording/attempt';
import styles from './Settings.module.css';

const PROVIDERS: { value: SummaryProvider; label: string; modelPlaceholder: string }[] = [
  { value: 'claude', label: 'Claude Code', modelPlaceholder: 'opus' },
  { value: 'openai', label: 'OpenAI-compatible server', modelPlaceholder: 'Required' },
  { value: 'qwen', label: 'Qwen Code', modelPlaceholder: "The tool's default" },
  { value: 'opencode', label: 'OpenCode', modelPlaceholder: "The tool's default" },
  { value: 'hermes', label: 'Hermes', modelPlaceholder: "The tool's default" },
];

function isProvider(value: string): value is SummaryProvider {
  return PROVIDERS.some((option) => option.value === value);
}

type Status = { kind: 'ok' | 'problem'; text: string } | null;

/** Summary-providers FR-10: what writes the summary. The API key only passes through; it is never read back. */
export function SummarySection() {
  const [saved, setSaved] = useState<SummarySettings | null>(null);
  const [provider, setProvider] = useState<SummaryProvider>('claude');
  const [model, setModel] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [saving, setSaving] = useState(false);
  const [status, setStatus] = useState<Status>(null);

  useEffect(() => {
    let mounted = true;
    attempt(summarySettings).then((reply) => {
      if (!mounted) return;
      if (reply.ok) {
        setSaved(reply.reply);
        setProvider(reply.reply.provider);
        setModel(reply.reply.model ?? '');
        setBaseUrl(reply.reply.base_url ?? '');
        return;
      }
      setStatus({ kind: 'problem', text: reply.text });
    });
    return () => {
      mounted = false;
    };
  }, []);

  const locked = saved === null || saving;
  const openai = provider === 'openai';
  const saveDisabled = locked || (openai && (model.trim() === '' || baseUrl.trim() === ''));

  function choose(next: SummaryProvider) {
    setProvider(next);
    setApiKey('');
    // The provider the app saved keeps its own model and address; every other choice starts empty.
    if (saved !== null && saved.provider === next) {
      setModel(saved.model ?? '');
      setBaseUrl(saved.base_url ?? '');
    } else {
      setModel('');
      setBaseUrl('');
    }
    setStatus(null);
  }

  function edit(change: () => void) {
    change();
    setStatus(null);
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (locked) return;
    setSaving(true);
    const trimmedModel = model.trim();
    const trimmedBase = baseUrl.trim();
    const reply = await attempt(() =>
      setSummarySettings({
        provider,
        model: trimmedModel,
        base_url: openai ? trimmedBase : '',
        api_key: openai ? apiKey : '',
      }),
    );
    setSaving(false);
    if (reply.ok) {
      setSaved(reply.reply);
      setProvider(reply.reply.provider);
      setModel(reply.reply.model ?? '');
      setBaseUrl(reply.reply.base_url ?? '');
      setApiKey('');
      setStatus({ kind: 'ok', text: 'Saved. New summaries use this.' });
      return;
    }
    // On `key_failed` the provider was saved but the key was not; the typed key stays for a retry.
    if (reply.code === 'key_failed') setSaved({ provider, model: trimmedModel, base_url: trimmedBase });
    setStatus({ kind: 'problem', text: reply.text });
  }

  const placeholder = PROVIDERS.find((option) => option.value === provider)?.modelPlaceholder ?? '';

  return (
    <section aria-labelledby="settings-summary" className={styles.section}>
      <h3 id="settings-summary">Summary</h3>
      <form className={styles.summaryForm} onSubmit={submit}>
        <label>
          Written by
          <select
            value={provider}
            disabled={locked}
            onChange={(event) => {
              const next = event.target.value;
              if (isProvider(next)) choose(next);
            }}
          >
            {PROVIDERS.map(({ value, label }) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label>
          Model
          <input
            type="text"
            value={model}
            disabled={locked}
            placeholder={placeholder}
            onChange={(event) => edit(() => setModel(event.target.value))}
          />
        </label>
        {openai && (
          <>
            <label>
              Server address
              <input
                type="text"
                value={baseUrl}
                disabled={locked}
                placeholder="https://api.openai.com/v1"
                onChange={(event) => edit(() => setBaseUrl(event.target.value))}
              />
            </label>
            <label>
              API key
              <input
                type="password"
                value={apiKey}
                disabled={locked}
                autoComplete="off"
                placeholder="Leave empty to keep the stored key"
                onChange={(event) => edit(() => setApiKey(event.target.value))}
              />
            </label>
          </>
        )}
        {openai && <p className={styles.muted}>The transcript is sent to this server.</p>}
        {provider === 'hermes' && (
          <p className={styles.muted}>
            While Hermes writes a summary, other programs on this Mac can read the transcript.
          </p>
        )}
        <button type="submit" disabled={saveDisabled}>
          Save
        </button>
        <p role="status" className={status?.kind === 'problem' ? styles.problem : styles.muted}>
          {status?.text ?? ''}
        </p>
      </form>
    </section>
  );
}
