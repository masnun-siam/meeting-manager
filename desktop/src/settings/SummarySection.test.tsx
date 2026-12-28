import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { deferred } from '../recording/test-status';
import { SummarySection } from './SummarySection';

vi.mock('../api', async () => (await import('../api.mock')).mockApi());

const summarySettings = vi.mocked(api.summarySettings);
const setSummarySettings = vi.mocked(api.setSummarySettings);
type ReadReply = Awaited<ReturnType<typeof api.summarySettings>>;
type SetReply = Awaited<ReturnType<typeof api.setSummarySettings>>;

const CLAUDE: ReadReply = { ok: true, provider: 'claude', model: 'opus', base_url: null };
const OPENAI: ReadReply = { ok: true, provider: 'openai', model: 'gpt-4o', base_url: 'https://api.openai.com/v1' };
const HERMES_NOTE = 'While Hermes writes a summary, other programs on this Mac can read the transcript.';

beforeEach(() => {
  vi.resetAllMocks();
  summarySettings.mockResolvedValue({ ok: true, provider: 'claude', model: null, base_url: null });
  setSummarySettings.mockImplementation(async ({ provider, model, base_url }) => ({
    ok: true,
    provider,
    model,
    base_url: provider === 'openai' ? base_url : null,
  }));
});

const select = () => screen.getByRole('combobox', { name: 'Written by' });
const modelInput = () => screen.getByRole('textbox', { name: 'Model' });
const addressInput = () => screen.getByRole('textbox', { name: 'Server address' });
const keyInput = () => screen.getByLabelText('API key');
const saveButton = () => screen.getByRole('button', { name: 'Save' });
const statusLine = () => screen.getByRole('status');

async function setup(reply: ReadReply = CLAUDE) {
  summarySettings.mockResolvedValue(reply);
  const user = userEvent.setup();
  render(<SummarySection />);
  await waitFor(() => expect(select()).toBeEnabled());
  return user;
}

describe('SummarySection', () => {
  it('is a labelled section whose controls are disabled until the settings are read', async () => {
    const read = deferred<ReadReply>();
    summarySettings.mockReturnValue(read.promise);
    render(<SummarySection />);

    expect(screen.getByRole('region', { name: 'Summary' })).toBeInTheDocument();
    expect(select()).toBeDisabled();
    expect(modelInput()).toBeDisabled();
    expect(saveButton()).toBeDisabled();

    await act(async () => read.resolve(OPENAI));
    expect(select()).toBeEnabled();
    expect(select()).toHaveValue('openai');
    expect(modelInput()).toHaveValue('gpt-4o');
    expect(addressInput()).toHaveValue('https://api.openai.com/v1');
    expect(statusLine()).toBeEmptyDOMElement();
  });

  it('fills null model and address as empty fields', async () => {
    await setup({ ok: true, provider: 'openai', model: null, base_url: null });

    expect(modelInput()).toHaveValue('');
    expect(addressInput()).toHaveValue('');
  });

  it('shows the server fields and the sending note only for openai', async () => {
    const user = await setup();

    expect(screen.queryByRole('textbox', { name: 'Server address' })).not.toBeInTheDocument();
    expect(screen.queryByLabelText('API key')).not.toBeInTheDocument();
    expect(screen.queryByText('The transcript is sent to this server.')).not.toBeInTheDocument();

    await user.selectOptions(select(), 'openai');

    expect(keyInput()).toHaveAttribute('type', 'password');
    expect(keyInput()).toHaveAttribute('autocomplete', 'off');
    expect(keyInput()).toHaveAttribute('placeholder', 'Leave empty to keep the stored key');
    expect(screen.getByText('The transcript is sent to this server.')).toBeInTheDocument();
  });

  it('uses the placeholder of the chosen provider', async () => {
    const user = await setup();

    expect(modelInput()).toHaveAttribute('placeholder', 'opus');
    await user.selectOptions(select(), 'openai');
    expect(modelInput()).toHaveAttribute('placeholder', 'Required');
    await user.selectOptions(select(), 'qwen');
    expect(modelInput()).toHaveAttribute('placeholder', "The tool's default");
  });

  it("clears the fields when switching provider and restores the saved provider's", async () => {
    const user = await setup();

    await user.type(modelInput(), ' sonnet');
    expect(modelInput()).toHaveValue('opus sonnet');

    await user.selectOptions(select(), 'openai');
    expect(modelInput()).toHaveValue('');
    await user.type(keyInput(), 'sk-123');

    await user.selectOptions(select(), 'claude');
    expect(modelInput()).toHaveValue('opus');

    await user.selectOptions(select(), 'qwen');
    expect(modelInput()).toHaveValue('');

    await user.selectOptions(select(), 'openai');
    expect(keyInput()).toHaveValue('');
  });

  it('disables Save for openai with a blank or whitespace-only model or address', async () => {
    const user = await setup(OPENAI);
    expect(saveButton()).toBeEnabled();

    await user.clear(modelInput());
    expect(saveButton()).toBeDisabled();
    await user.type(modelInput(), 'gpt-4o');

    await user.clear(addressInput());
    expect(saveButton()).toBeDisabled();
    await user.type(addressInput(), '   ');
    expect(saveButton()).toBeDisabled();
    await user.type(addressInput(), 'https://api.openai.com/v1');
    expect(saveButton()).toBeEnabled();
  });

  it('sends the trimmed settings for claude without a server address or key', async () => {
    const user = await setup();

    await user.clear(modelInput());
    await user.type(modelInput(), '  sonnet  ');
    await user.click(saveButton());

    expect(setSummarySettings.mock.calls).toEqual([
      [{ provider: 'claude', model: 'sonnet', base_url: '', api_key: '' }],
    ]);
    expect(statusLine()).toHaveTextContent('Saved. New summaries use this.');
  });

  it('sends the trimmed server address and the key as typed for openai', async () => {
    const user = await setup(OPENAI);

    await user.clear(addressInput());
    await user.type(addressInput(), '  https://my.server/v1  ');
    await user.type(keyInput(), 'sk-123');
    await user.click(saveButton());

    expect(setSummarySettings.mock.calls).toEqual([
      [{ provider: 'openai', model: 'gpt-4o', base_url: 'https://my.server/v1', api_key: 'sk-123' }],
    ]);
  });

  it('refills the form from the reply and clears the key input after a save', async () => {
    const user = await setup(OPENAI);

    await user.type(keyInput(), 'sk-123');
    await user.click(saveButton());

    await waitFor(() => expect(keyInput()).toHaveValue(''));
    expect(modelInput()).toHaveValue('gpt-4o');
    expect(addressInput()).toHaveValue('https://api.openai.com/v1');
    expect(statusLine()).toHaveTextContent('Saved. New summaries use this.');
  });

  it('keeps the typed key and shows the reason when the key failed', async () => {
    setSummarySettings.mockResolvedValue({ ok: false, code: 'key_failed', message: 'the key was refused' });
    const user = await setup();

    await user.selectOptions(select(), 'openai');
    await user.type(modelInput(), 'm1');
    await user.type(addressInput(), 'https://my.server/v1');
    await user.type(keyInput(), 'sk-123');
    await user.click(saveButton());

    expect(await screen.findByText('the key was refused')).toBe(statusLine());
    expect(keyInput()).toHaveValue('sk-123');

    // The provider itself was saved, so coming back to it restores its fields.
    await user.selectOptions(select(), 'claude');
    expect(modelInput()).toHaveValue('');
    await user.selectOptions(select(), 'openai');
    expect(modelInput()).toHaveValue('m1');
    expect(addressInput()).toHaveValue('https://my.server/v1');
  });

  it('shows the reason and keeps everything typed when the save is refused', async () => {
    setSummarySettings.mockResolvedValue({ ok: false, code: 'refused', message: 'no provider accepted this' });
    const user = await setup(OPENAI);

    await user.type(modelInput(), ' mini');
    await user.type(keyInput(), 'sk-123');
    await user.click(saveButton());

    expect(await screen.findByText('no provider accepted this')).toBe(statusLine());
    expect(modelInput()).toHaveValue('gpt-4o mini');
    expect(addressInput()).toHaveValue('https://api.openai.com/v1');
    expect(keyInput()).toHaveValue('sk-123');
  });

  it('shows a rejected read and keeps the controls disabled', async () => {
    summarySettings.mockRejectedValue(new Error('ipc closed'));
    render(<SummarySection />);

    expect(await screen.findByText('Could not reach the Meeting app: ipc closed')).toBe(statusLine());
    expect(select()).toBeDisabled();
    expect(modelInput()).toBeDisabled();
    expect(saveButton()).toBeDisabled();
  });

  it('shows a failed read and keeps the controls disabled', async () => {
    summarySettings.mockResolvedValue({ ok: false, code: 'not_configured', message: 'Run meeting install' });
    render(<SummarySection />);

    expect(await screen.findByText('Run meeting install')).toBe(statusLine());
    expect(select()).toBeDisabled();
  });

  it('does not start a second save while one is running', async () => {
    const save = deferred<SetReply>();
    setSummarySettings.mockReturnValue(save.promise);
    const user = await setup();

    await user.click(saveButton());

    expect(setSummarySettings).toHaveBeenCalledTimes(1);
    expect(select()).toBeDisabled();
    expect(modelInput()).toBeDisabled();
    expect(saveButton()).toBeDisabled();
    await user.click(saveButton());
    expect(setSummarySettings).toHaveBeenCalledTimes(1);

    await act(async () => save.resolve(CLAUDE));
    expect(saveButton()).toBeEnabled();
    expect(statusLine()).toHaveTextContent('Saved. New summaries use this.');
  });

  it('clears the status line when a field is edited', async () => {
    const user = await setup();

    await user.click(saveButton());
    expect(statusLine()).toHaveTextContent('Saved. New summaries use this.');

    await user.type(modelInput(), ' x');
    expect(statusLine()).toBeEmptyDOMElement();
  });

  it('warns that other programs can read the transcript while Hermes writes', async () => {
    const user = await setup({ ok: true, provider: 'hermes', model: null, base_url: null });

    expect(screen.getByText(HERMES_NOTE)).toBeInTheDocument();

    await user.selectOptions(select(), 'openai');
    expect(screen.queryByText(HERMES_NOTE)).not.toBeInTheDocument();
  });
});
