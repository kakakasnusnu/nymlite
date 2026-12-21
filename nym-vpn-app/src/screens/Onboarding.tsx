import { useEffect, useMemo, useState } from 'react';
import type { AccountLinks } from '../types/tauri';
import { ipc } from '../lib/ipc';
import { friendlyError } from '../lib/errors';
import { openExternal } from '../lib/open';
import { useApp } from '../store/app';
import { AlertIcon } from '../components/Icons';

const WORD_COUNT = 24;

export function OnboardingScreen() {
  const addAccount = useApp((s) => s.addAccount);
  const [mnemonic, setMnemonic] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [links, setLinks] = useState<AccountLinks | null>(null);

  useEffect(() => {
    void ipc
      .accountLinks('en')
      .then(setLinks)
      .catch(() => {});
  }, []);

  const words = useMemo(
    () => mnemonic.trim().split(/\s+/).filter(Boolean),
    [mnemonic],
  );

  const canSubmit = words.length > 0 && !busy;

  const submit = async () => {
    if (!canSubmit) return;
    setError(null);
    setBusy(true);
    try {
      await addAccount(mnemonic);
    } catch (e) {
      setError(friendlyError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="onboard">
      <div className="onboard-card">
        <div className="onboard-logo">
          <img src="/icon.svg" alt="" />
          <div className="name">NymLite</div>
        </div>

        <h1>Add your Nym account</h1>
        <p>
          Enter the 24-word recovery phrase for your NymVPN account. It is used
          on this device to derive your account credentials and is never sent to
          NymLite servers.
        </p>

        <div className="mnemonic-label">
          <span>Recovery phrase</span>
          <span className="muted" style={{ fontWeight: 500 }}>
            {words.length} / {WORD_COUNT} words
          </span>
        </div>
        <textarea
          className="input mnemonic-input"
          placeholder="word one two three …"
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          value={mnemonic}
          disabled={busy}
          onChange={(e) => {
            setMnemonic(e.target.value);
            if (error) setError(null);
          }}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
              void submit();
            }
          }}
          aria-label="Recovery phrase"
        />

        {error && (
          <div className="banner danger" style={{ marginTop: 12 }} role="alert">
            <AlertIcon />
            <div>{error}</div>
          </div>
        )}

        <div className="onboard-actions">
          <button
            type="button"
            className="btn primary"
            disabled={!canSubmit}
            onClick={() => void submit()}
          >
            {busy ? <span className="spinner" /> : null}
            {busy ? 'Adding account…' : 'Add account'}
          </button>
          {words.length > 0 && words.length !== WORD_COUNT && !busy && (
            <span className="muted" style={{ fontSize: 12.5 }}>
              A recovery phrase usually has {WORD_COUNT} words.
            </span>
          )}
        </div>

        {(links?.signUp || links?.signIn) && (
          <div className="onboard-links">
            <span>No account yet?</span>
            {links.signUp && (
              <button
                type="button"
                className="link-btn"
                onClick={() => void openExternal(links.signUp)}
              >
                Create an account
              </button>
            )}
            {links.signIn && (
              <>
                <span>·</span>
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => void openExternal(links.signIn)}
                >
                  Sign in to an existing one
                </button>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
