/**
 * Small shared utilities.
 */

/** Generate a reasonably-unique id without relying on `crypto.randomUUID`
 * (which is unavailable on non-secure origins). Mirrors the backend's approach. */
export function uid(short = false): string {
  const time = Date.now().toString(36);
  const rand = Math.floor(Math.random() * 0xffffffff).toString(36);
  const s = `${time}${rand}`;
  return short ? s.slice(0, 8) : s;
}

/**
 * Copy plain text to the clipboard. Uses the async Clipboard API in secure
 * contexts and falls back to a hidden textarea + `document.execCommand('copy')`
 * on plain-HTTP LAN origins (where `navigator.clipboard` is undefined).
 */
export async function copyToClipboard(text: string): Promise<boolean> {
  if (window.isSecureContext && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      /* fall through to legacy textarea path */
    }
  }
  return copyToClipboardSync(text);
}

/** Synchronous textarea copy path (safe on non-secure origins and immediate user clicks). */
export function copyToClipboardSync(text: string): boolean {
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.position = 'fixed';
    ta.style.top = '-1000px';
    ta.style.left = '-1000px';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.focus({ preventScroll: true });
    ta.select();
    ta.setSelectionRange(0, text.length);
    const ok = document.execCommand('copy');
    ta.remove();
    return ok;
  } catch {
    return false;
  }
}
