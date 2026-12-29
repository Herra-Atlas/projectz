import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The custom endpoint page's state.
 *
 * # Why this is its own hook rather than part of the API's
 *
 * The name and the certificate belong to the installation, not to one feature: the
 * API is reached by them today and the website will be tomorrow. Keeping the record
 * read here -- rather than duplicated into the API's status -- is what stops the two
 * pages disagreeing about whether the address is public.
 */

export type EndpointBind = "loopback" | "lan" | "public";

/** An issued certificate, as the page shows it. */
export type CertificateView = {
  host: string;
  issuer: string;
  subject: string;
  validFrom: string;
  validTo: string;
  daysRemaining: number;
  /** Renewal happens on its own a month before the expiry, so the page can warn. */
  renewalDue: boolean;
  expired: boolean;
};

export type EndpointStatus = {
  /** Whether any feature has asked for the door to be open. */
  wanted: boolean;
  running: boolean;
  /** The address it is really answering on, which changes when a certificate lands. */
  url: string | null;
  publicHost: string;
  autoTls: boolean;
  tlsActive: boolean;
  bind: EndpointBind;
  autoTlsEmail: string;
  certificate: CertificateView | null;
  certificateIssued: boolean;
  /** The authority's own words about the last refusal, when there was one. */
  certificateError: string | null;
  /** The order's progress lines, newest last. */
  tlsLog: string[];
  error: string | null;
};

/** One save, as operations. Mirrors `endpoint::SaveInput` on the Rust side. */
export type EndpointSaveInput = {
  publicHost?: string;
  autoTls?: boolean;
  autoTlsEmail?: string;
  bind?: EndpointBind;
  /** Drops the cached certificate and places a new order on the next reconcile. */
  renewTls?: boolean;
};

export type EndpointStore = {
  status: EndpointStatus | null;
  error: string | null;
  busy: boolean;
  save: (input: EndpointSaveInput) => Promise<EndpointStatus>;
  refresh: () => Promise<void>;
};

export function useEndpoint(enabled: boolean): EndpointStore {
  const [status, setStatus] = useState<EndpointStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<EndpointStatus>("endpoint_status");
      setStatus(next);
      setError(null);
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    void refresh();
  }, [enabled, refresh]);

  // **The certificate's own outcome arrives on this event, not in a reply.** An
  // order finishes minutes after the press that started it; the only thing that
  // knows a certificate appeared, or was refused, is the backend's own report. A
  // page that only read on mount would sit on "waiting" over a working certificate.
  useEffect(() => {
    if (!enabled) return;
    const stop = listen("endpoint-event", () => {
      void refresh();
    });
    return () => {
      void stop.then((off) => off());
    };
  }, [enabled, refresh]);

  const save = useCallback(async (input: EndpointSaveInput) => {
    setBusy(true);
    try {
      const next = await invoke<EndpointStatus>("endpoint_save", { input });
      setStatus(next);
      setError(null);
      return next;
    } catch (reason) {
      setError(String(reason));
      throw reason;
    } finally {
      setBusy(false);
    }
  }, []);

  return { status, error, busy, save, refresh };
}
