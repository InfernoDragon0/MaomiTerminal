/**
 * Passkeys for the desktop's PIN lock (see `crates/remote/PROTOCOL.md`, PIN lock): the server hands out a
 * challenge, the browser asks Face ID (or the phone's passcode), and the signed answer goes back. HTTPS only.
 */

/** What `POST /api/passkey/options` answers. */
export interface PasskeyOptions {
  challenge: string;
  rpId: string;
  credentials: string[];
  user: { id: string; name: string };
}

export function fromB64url(text: string): Uint8Array<ArrayBuffer> {
  const b64 = text.replace(/-/g, "+").replace(/_/g, "/");
  const bin = atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4));
  const out = new Uint8Array(new ArrayBuffer(bin.length));
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export function toB64url(data: ArrayBuffer | Uint8Array): string {
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

const TIMEOUT_MS = 60_000;

export function creationOptions(o: PasskeyOptions): PublicKeyCredentialCreationOptions {
  return {
    challenge: fromB64url(o.challenge),
    rp: { id: o.rpId, name: "Maomi" },
    user: { id: fromB64url(o.user.id), name: o.user.name, displayName: o.user.name },
    // ES256 only: the desktop checks P-256 signatures.
    pubKeyCredParams: [{ type: "public-key", alg: -7 }],
    authenticatorSelection: { userVerification: "required", residentKey: "discouraged" },
    attestation: "none",
    excludeCredentials: o.credentials.map((id) => ({ type: "public-key", id: fromB64url(id) })),
    timeout: TIMEOUT_MS,
  };
}

export function requestOptions(o: PasskeyOptions): PublicKeyCredentialRequestOptions {
  return {
    challenge: fromB64url(o.challenge),
    rpId: o.rpId,
    allowCredentials: o.credentials.map((id) => ({ type: "public-key", id: fromB64url(id) })),
    userVerification: "required",
    timeout: TIMEOUT_MS,
  };
}

/** True when this browser can make passkeys (a secure page with WebAuthn). */
export function passkeysAvailable(): boolean {
  return globalThis.isSecureContext === true && typeof globalThis.PublicKeyCredential === "function";
}

function post(path: string, body: unknown): Promise<Response> {
  return fetch(path, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
}

export type Purpose = "register" | "unlock";

async function options(purpose: Purpose): Promise<PasskeyOptions | null> {
  try {
    const res = await post("/api/passkey/options", { purpose });
    return res.ok ? ((await res.json()) as PasskeyOptions) : null;
  } catch {
    return null;
  }
}

/** The server's challenge lives 120 s; one older than this is fetched again. */
const FRESH_MS = 90_000;

export interface Preloaded {
  /** The challenge to answer now. Each one answers once. */
  take(): Promise<PasskeyOptions | null>;
  /** Fetches the next challenge. Call it once the taken one was answered: a new one replaces it on the server. */
  refresh(): void;
}

/**
 * Fetches the challenge before the tap. iOS allows Face ID only right after a tap, and a slow fetch in between
 * makes it refuse. The server keeps one challenge per device, so `take` waits for a fetch still on its way.
 */
export function preloadOptions(
  purpose: Purpose,
  fetchOptions: (p: Purpose) => Promise<PasskeyOptions | null> = options,
  now: () => number = Date.now,
): Preloaded {
  let current: { o: PasskeyOptions; at: number } | null = null;
  let pending: Promise<void> | null = null;
  const load = (): Promise<void> => {
    pending ??= fetchOptions(purpose)
      .then((o) => {
        current = o ? { o, at: now() } : null;
      })
      .finally(() => {
        pending = null;
      });
    return pending;
  };
  void load();
  return {
    async take() {
      if (pending) await pending;
      if (!current || now() - current.at > FRESH_MS) await load();
      const o = current?.o ?? null;
      current = null;
      return o;
    },
    refresh() {
      void load();
    },
  };
}

/** Makes a passkey for this phone with preloaded register options; null when it worked, else a line to show. */
export async function registerPasskey(o: PasskeyOptions | null): Promise<string | null> {
  try {
    if (!o) return "The desktop did not start the setup. Try again.";
    const cred = (await navigator.credentials.create({ publicKey: creationOptions(o) })) as PublicKeyCredential | null;
    if (!cred) return "Setup was cancelled.";
    const r = cred.response as AuthenticatorAttestationResponse;
    const res = await post("/api/passkey/register", {
      clientDataJSON: toB64url(r.clientDataJSON),
      attestationObject: toB64url(r.attestationObject),
    });
    return res.status === 204 ? null : "The desktop refused this passkey.";
  } catch {
    return "Setup was cancelled or did not work.";
  }
}

/** Asks for the passkey and sends the answer to `/api/unlock`; null when Face ID was cancelled or failed. */
export async function unlockWithPasskey(o: PasskeyOptions | null): Promise<Response | null> {
  if (!o) return null;
  let cred: PublicKeyCredential | null;
  try {
    cred = (await navigator.credentials.get({ publicKey: requestOptions(o) })) as PublicKeyCredential | null;
  } catch {
    return null;
  }
  if (!cred) return null;
  const r = cred.response as AuthenticatorAssertionResponse;
  return post("/api/unlock", {
    passkey: {
      id: toB64url(cred.rawId),
      clientDataJSON: toB64url(r.clientDataJSON),
      authenticatorData: toB64url(r.authenticatorData),
      signature: toB64url(r.signature),
    },
  });
}
