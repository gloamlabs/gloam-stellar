/**
 * A read asked again when the node is only busy: its queue is full, or it is limiting requests.
 * `missing`: also when it says an account that must exist isn't there, which one node behind a
 * shared address answers while it catches up. For reads and simulations only: nothing that was
 * sent is ever sent again here.
 */
export async function busy<T>(f: () => Promise<T>, { missing = false, wait = 3000 } = {}): Promise<T> {
  for (let i = 0; ; i++) {
    try {
      return await f();
    } catch (e) {
      const { code, message } = (e ?? {}) as { code?: number; message?: string };
      const again = code === -32004 || code === 429 || (missing && /^Account not found/.test(message ?? ""));
      if (i === 4 || !again) throw e;
      await new Promise((r) => setTimeout(r, wait * (i + 1)));
    }
  }
}
