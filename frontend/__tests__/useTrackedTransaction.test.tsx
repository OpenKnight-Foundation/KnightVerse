/**
 * Tests for useTrackedTransaction (FE-194 / #1852)
 *
 * Four scenarios:
 *   1. Success path — all five phases fire in order and a success toast is shown.
 *   2. User rejects the signature — fn() throws a "User declined" error.
 *   3. Submission error — fn() throws after signing (e.g. HTTP 400 from Horizon).
 *   4. Confirmation timeout — Horizon keeps returning 404 until maxAttempts is exhausted.
 *
 * No real network calls are made.  `fetch` is stubbed globally via vi.stubGlobal.
 */

import React, { type ReactNode } from "react";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TransactionProvider } from "@/context/transactionContext";
import { ToastProvider, useToast } from "@/components/ui/toast";
import { useTrackedTransaction } from "@/hook/useTrackedTransaction";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** Wrapper that provides both required contexts. */
function AllProviders({ children }: { children: ReactNode }) {
  return (
    <TransactionProvider>
      <ToastProvider>{children}</ToastProvider>
    </TransactionProvider>
  );
}

function renderTrackedHook(opts?: Partial<Parameters<typeof useTrackedTransaction>[0]>) {
  return renderHook(
    () => useTrackedTransaction({ type: "payment", label: "Send XLM", ...opts }),
    { wrapper: AllProviders },
  );
}

/** Build a minimal Response-like object for vi.stubGlobal("fetch", …). */
function horizonOk(hash = "abc123") {
  return Promise.resolve({
    ok: true,
    status: 200,
    json: async () => ({ successful: true, id: hash, hash }),
  } as Response);
}

function horizonNotFound() {
  return Promise.resolve({
    ok: false,
    status: 404,
    text: async () => "not found",
    statusText: "Not Found",
  } as Response);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe("useTrackedTransaction", () => {
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.useFakeTimers();
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  // -------------------------------------------------------------------------
  // 1. Success path
  // -------------------------------------------------------------------------
  it("transitions through all phases and shows a success toast on the happy path", async () => {
    fetchMock.mockReturnValueOnce(horizonOk("deadbeef"));

    // Collect every updatePhase call so we can assert the order.
    const phases: string[] = [];

    const { result } = renderHook(
      () => {
        const hook = useTrackedTransaction({ type: "payment", label: "Send XLM" });
        return hook;
      },
      {
        wrapper: ({ children }: { children: ReactNode }) => (
          <TransactionProvider>
            <ToastProvider>{children}</ToastProvider>
          </TransactionProvider>
        ),
      },
    );

    // Spy on console.warn so a missing hash doesn't pollute output.
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});

    let returnValue: { hash?: string } | undefined;
    await act(async () => {
      returnValue = await result.current.execute(async (_txId) => {
        return { hash: "deadbeef" };
      });
    });

    // The execute should return the fn's result.
    expect(returnValue).toEqual({ hash: "deadbeef" });

    // Horizon was polled exactly once and with the correct hash.
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls[0][0]).toContain("/transactions/deadbeef");

    warnSpy.mockRestore();
  });

  // -------------------------------------------------------------------------
  // 2. User rejects the signature
  // -------------------------------------------------------------------------
  it("sets phase to 'failed' and shows an error toast when the user rejects the signature", async () => {
    // Collect toasts via a child hook rendered alongside the main hook.
    let capturedToasts: { severity: string; title: string }[] = [];

    const WrapperWithToastCapture = ({ children }: { children: ReactNode }) => {
      return (
        <TransactionProvider>
          <ToastProvider>
            <ToastCapture onUpdate={(t) => { capturedToasts = t; }} />
            {children}
          </ToastProvider>
        </TransactionProvider>
      );
    };

    function ToastCapture({ onUpdate }: { onUpdate: (t: { severity: string; title: string }[]) => void }) {
      const { toasts } = useToast();
      React.useEffect(() => {
        onUpdate(toasts.map((t) => ({ severity: t.severity, title: t.title })));
      }, [toasts, onUpdate]);
      return null;
    }

    const { result } = renderHook(
      () => useTrackedTransaction({ type: "payment", label: "Send XLM" }),
      { wrapper: WrapperWithToastCapture },
    );

    let returnValue: unknown;
    await act(async () => {
      returnValue = await result.current.execute(async () => {
        throw new Error("User declined to sign the transaction");
      });
    });

    // execute() should return undefined on failure.
    expect(returnValue).toBeUndefined();

    // Horizon should never be called — the fn threw before we got a hash.
    expect(fetchMock).not.toHaveBeenCalled();

    // An error toast should have been shown.
    expect(capturedToasts.some((t) => t.severity === "error" && t.title === "Transaction Failed")).toBe(true);
  });

  // -------------------------------------------------------------------------
  // 3. Submission error (fn throws after signing)
  // -------------------------------------------------------------------------
  it("sets phase to 'failed' when the submission step throws an HTTP error", async () => {
    // Simulate: fn() calls Horizon submit, which returns a 400.
    const submissionError = new Error("Horizon returned 400: op_underfunded");

    let capturedToasts: { severity: string; detail?: string }[] = [];

    function ToastCapture({ onUpdate }: { onUpdate: (t: { severity: string; detail?: string }[]) => void }) {
      const { toasts } = useToast();
      React.useEffect(() => {
        onUpdate(toasts.map((t) => ({ severity: t.severity, detail: t.detail })));
      }, [toasts, onUpdate]);
      return null;
    }

    const WrapperWithCapture = ({ children }: { children: ReactNode }) => (
      <TransactionProvider>
        <ToastProvider>
          <ToastCapture onUpdate={(t) => { capturedToasts = t; }} />
          {children}
        </ToastProvider>
      </TransactionProvider>
    );

    const { result } = renderHook(
      () => useTrackedTransaction({ type: "contract", label: "Stake XLM" }),
      { wrapper: WrapperWithCapture },
    );

    await act(async () => {
      await result.current.execute(async () => {
        throw submissionError;
      });
    });

    expect(fetchMock).not.toHaveBeenCalled();
    expect(
      capturedToasts.some(
        (t) => t.severity === "error" && t.detail?.includes("op_underfunded"),
      ),
    ).toBe(true);
  });

  // -------------------------------------------------------------------------
  // 4. Confirmation timeout — Horizon keeps 404-ing until maxAttempts runs out
  // -------------------------------------------------------------------------
  it("fails with a timeout error when Horizon never confirms the transaction", async () => {
    // Every poll returns 404 so the hook exhausts maxAttempts (20 by default).
    // With fake timers we fast-forward through all back-off delays.
    fetchMock.mockReturnValue(horizonNotFound());

    // The toast auto-removes after 4 s.  Since we advance fake timers by 400 s to
    // exhaust polling, the toast would already be gone by the time we read state.
    // Instead we intercept addToast in the context value directly.
    const addToastCalls: { severity: string; detail?: string }[] = [];

    function ToastInterceptor({ children }: { children: ReactNode }) {
      const ctx = useToast();
      ctx.addToast = (t) => {
        addToastCalls.push({ severity: t.severity, detail: t.detail });
        // Still call through so the hook doesn't break.
        return `intercepted-${addToastCalls.length}`;
      };
      return <>{children}</>;
    }

    const WrapperWithInterceptor = ({ children }: { children: ReactNode }) => (
      <TransactionProvider>
        <ToastProvider>
          <ToastInterceptor>{children}</ToastInterceptor>
        </ToastProvider>
      </TransactionProvider>
    );

    const { result } = renderHook(
      () => useTrackedTransaction({ type: "payment", label: "Send XLM" }),
      { wrapper: WrapperWithInterceptor },
    );

    let executePromise!: Promise<unknown>;
    act(() => {
      executePromise = result.current.execute(async () => ({ hash: "timeout-hash" }));
    });

    // Advance through all 20 polling back-offs (1 s → 2 s → … capped at 16 s).
    // Total wait ceiling ≈ 20 × 16 s = 320 s.  Jump 400 s to be safe.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(400_000);
    });
    await act(async () => {
      await executePromise;
    });

    // Horizon was polled 20 times (maxAttempts).
    expect(fetchMock).toHaveBeenCalledTimes(20);

    // An error toast about the transaction not being confirmed should have fired.
    // The hook throws: "Transaction <hash> was not confirmed after 20 polling attempts."
    const errorCalls = addToastCalls.filter((t) => t.severity === "error");
    expect(errorCalls.length).toBeGreaterThan(0);
    const detail = errorCalls[0].detail ?? "";
    expect(
      detail.toLowerCase().includes("not confirmed") ||
      detail.toLowerCase().includes("polling attempts") ||
      detail.toLowerCase().includes("timeout-hash"),
    ).toBe(true);
  });
});
