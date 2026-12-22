/**
 * FE-200: Unit tests for `lib/utils.ts`
 *
 * Table-driven tests for every exported function: cn, truncateAddress,
 * formatNumber, formatXLM, formatRelativeTime, formatDuration,
 * isValidStellarAddress, copyToClipboard, debounce, throttle, sleep,
 * generateId — including edge cases and boundary values.
 *
 * @vitest-environment jsdom
 */
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";
import {
  cn,
  copyToClipboard,
  debounce,
  formatDuration,
  formatNumber,
  formatRelativeTime,
  formatXLM,
  generateId,
  isValidStellarAddress,
  sleep,
  throttle,
  truncateAddress,
} from "@/lib/utils";

// ---------------------------------------------------------------------------
// cn
// ---------------------------------------------------------------------------

describe("cn", () => {
  it("merges plain class strings", () => {
    expect(cn("foo", "bar")).toBe("foo bar");
  });

  it("resolves tailwind conflicts in favour of the last class", () => {
    // tailwind-merge keeps the last conflicting utility
    expect(cn("p-2", "p-4")).toBe("p-4");
  });

  it("filters falsy conditional values", () => {
    expect(cn("base", false && "hidden", null, undefined, "extra")).toBe(
      "base extra",
    );
  });

  it("handles an empty call", () => {
    expect(cn()).toBe("");
  });

  it("accepts an object of conditionals", () => {
    expect(cn({ active: true, disabled: false })).toBe("active");
  });
});

// ---------------------------------------------------------------------------
// truncateAddress
// ---------------------------------------------------------------------------

describe("truncateAddress", () => {
  const FULL = "GABCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKLMNOPQRSTUVWXYZ";

  it("truncates to default start/end chars", () => {
    const result = truncateAddress(FULL);
    expect(result).toBe(`${FULL.slice(0, 4)}...${FULL.slice(-4)}`);
  });

  it("truncates with custom start and end lengths", () => {
    const result = truncateAddress(FULL, 6, 6);
    expect(result).toBe(`${FULL.slice(0, 6)}...${FULL.slice(-6)}`);
  });

  it("returns the full address when it is shorter than start + end chars", () => {
    const short = "GABCD";
    expect(truncateAddress(short, 4, 4)).toBe(short);
  });

  it("returns an empty string unchanged", () => {
    expect(truncateAddress("")).toBe("");
  });

  it("returns address exactly at the threshold unchanged", () => {
    const address = "GABCDEFGH"; // length 9 == 4 + 4 + 1 boundary
    expect(truncateAddress(address, 4, 5)).toBe(address);
  });
});

// ---------------------------------------------------------------------------
// formatNumber
// ---------------------------------------------------------------------------

describe("formatNumber", () => {
  const cases: Array<[number, string]> = [
    [0, "0"],
    [999, "999"],
    [1000, "1,000"],
    [1234567, "1,234,567"],
    [-1000, "-1,000"],
  ];

  it.each(cases)("formatNumber(%s) → %s", (input, expected) => {
    expect(formatNumber(input)).toBe(expected);
  });
});

// ---------------------------------------------------------------------------
// formatXLM
// ---------------------------------------------------------------------------

describe("formatXLM", () => {
  const cases: Array<[string | number, number | undefined, string]> = [
    [10, undefined, "10.00 XLM"],
    [10.5, undefined, "10.50 XLM"],
    ["10.5", undefined, "10.50 XLM"],
    [0, undefined, "0.00 XLM"],
    [1.23456, 4, "1.2346 XLM"],
    ["0.001", 3, "0.001 XLM"],
  ];

  it.each(cases)("formatXLM(%s, %s) → %s", (amount, decimals, expected) => {
    if (decimals === undefined) {
      expect(formatXLM(amount)).toBe(expected);
    } else {
      expect(formatXLM(amount, decimals)).toBe(expected);
    }
  });
});

// ---------------------------------------------------------------------------
// formatRelativeTime
// ---------------------------------------------------------------------------

describe("formatRelativeTime", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("returns seconds ago for timestamps within the last minute", () => {
    const now = Date.now();
    vi.setSystemTime(now);
    expect(formatRelativeTime(now - 1_000)).toBe("1 second ago");
    expect(formatRelativeTime(now - 45_000)).toBe("45 seconds ago");
  });

  it("uses the singular for exactly 1 second ago", () => {
    const now = Date.now();
    vi.setSystemTime(now);
    expect(formatRelativeTime(now - 1_000)).toBe("1 second ago");
  });

  it("returns minutes ago for timestamps 1-59 minutes old", () => {
    const now = Date.now();
    vi.setSystemTime(now);
    expect(formatRelativeTime(now - 60_000)).toBe("1 minute ago");
    expect(formatRelativeTime(now - 3_540_000)).toBe("59 minutes ago");
  });

  it("returns hours ago for timestamps 1-23 hours old", () => {
    const now = Date.now();
    vi.setSystemTime(now);
    expect(formatRelativeTime(now - 3_600_000)).toBe("1 hour ago");
    expect(formatRelativeTime(now - 23 * 3_600_000)).toBe("23 hours ago");
  });

  it("returns days ago for timestamps >= 24 hours old", () => {
    const now = Date.now();
    vi.setSystemTime(now);
    expect(formatRelativeTime(now - 86_400_000)).toBe("1 day ago");
    expect(formatRelativeTime(now - 3 * 86_400_000)).toBe("3 days ago");
  });

  it("uses singular for 1 minute, 1 hour, 1 day", () => {
    const now = Date.now();
    vi.setSystemTime(now);
    expect(formatRelativeTime(now - 60_000)).toBe("1 minute ago");
    expect(formatRelativeTime(now - 3_600_000)).toBe("1 hour ago");
    expect(formatRelativeTime(now - 86_400_000)).toBe("1 day ago");
  });
});

// ---------------------------------------------------------------------------
// formatDuration
// ---------------------------------------------------------------------------

describe("formatDuration", () => {
  const cases: Array<[number, string]> = [
    [0, "0s"],
    [999, "0s"],
    [1_000, "1s"],
    [59_000, "59s"],
    [60_000, "1m 0s"],
    [90_000, "1m 30s"],
    [3_600_000, "1h 0m"],
    [3_660_000, "1h 1m"],
    [5_400_000, "1h 30m"],
  ];

  it.each(cases)("formatDuration(%s ms) → %s", (ms, expected) => {
    expect(formatDuration(ms)).toBe(expected);
  });
});

// ---------------------------------------------------------------------------
// isValidStellarAddress
// ---------------------------------------------------------------------------

describe("isValidStellarAddress", () => {
  // All test addresses are exactly 56 chars: G + 55 uppercase alphanumeric.
  const validCases = [
    "G" + "A".repeat(55),
    "G" + "B".repeat(55),
    "G" + "2".repeat(55),
  ];

  const invalidCases: Array<[string, string]> = [
    ["", "empty string"],
    ["X" + "B".repeat(55), "starts with X, not G"],
    ["G" + "a".repeat(55), "contains lowercase"],
    ["G" + "A".repeat(54), "too short (55 chars total)"],
    ["G" + "A".repeat(56), "too long (57 chars total)"],
    ["G" + "A".repeat(54) + "!", "contains special character"],
  ];

  it.each(validCases)("accepts valid address %s", (address) => {
    expect(isValidStellarAddress(address)).toBe(true);
  });

  it.each(invalidCases)("rejects: %s (%s)", (address) => {
    expect(isValidStellarAddress(address)).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// copyToClipboard
// ---------------------------------------------------------------------------

describe("copyToClipboard", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("uses navigator.clipboard.writeText when available in a secure context", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(window, "isSecureContext", {
      value: true,
      configurable: true,
    });
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
      writable: true,
    });

    await copyToClipboard("hello");
    expect(writeText).toHaveBeenCalledOnce();
    expect(writeText).toHaveBeenCalledWith("hello");
  });

  it("falls back to execCommand when clipboard API is unavailable", async () => {
    Object.defineProperty(window, "isSecureContext", {
      value: false,
      configurable: true,
    });
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
      writable: true,
    });

    // jsdom does not define execCommand; install a stub so the fallback path runs.
    const execCommand = vi.fn().mockReturnValue(true);
    Object.defineProperty(document, "execCommand", {
      value: execCommand,
      configurable: true,
      writable: true,
    });

    await copyToClipboard("fallback text");
    expect(execCommand).toHaveBeenCalledWith("copy");
  });
});

// ---------------------------------------------------------------------------
// debounce
// ---------------------------------------------------------------------------

describe("debounce", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("does not invoke the function before the wait expires", () => {
    const fn = vi.fn();
    const debounced = debounce(fn, 200);

    debounced();
    expect(fn).not.toHaveBeenCalled();

    vi.advanceTimersByTime(199);
    expect(fn).not.toHaveBeenCalled();
  });

  it("invokes the function once after the wait", () => {
    const fn = vi.fn();
    const debounced = debounce(fn, 200);

    debounced();
    vi.advanceTimersByTime(200);
    expect(fn).toHaveBeenCalledOnce();
  });

  it("resets the timer on each call, firing only once", () => {
    const fn = vi.fn();
    const debounced = debounce(fn, 200);

    debounced();
    vi.advanceTimersByTime(100);
    debounced();
    vi.advanceTimersByTime(100);
    debounced();
    vi.advanceTimersByTime(200);

    expect(fn).toHaveBeenCalledOnce();
  });

  it("passes the last set of arguments to the wrapped function", () => {
    const fn = vi.fn();
    const debounced = debounce(fn, 100);

    debounced("first");
    debounced("second");
    vi.advanceTimersByTime(100);

    expect(fn).toHaveBeenCalledWith("second");
  });
});

// ---------------------------------------------------------------------------
// throttle
// ---------------------------------------------------------------------------

describe("throttle", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("calls the function immediately on the first invocation", () => {
    const fn = vi.fn();
    const throttled = throttle(fn, 300);

    throttled();
    expect(fn).toHaveBeenCalledOnce();
  });

  it("suppresses subsequent calls within the limit window", () => {
    const fn = vi.fn();
    const throttled = throttle(fn, 300);

    throttled();
    throttled();
    throttled();
    expect(fn).toHaveBeenCalledOnce();
  });

  it("allows a second call once the limit window expires", () => {
    const fn = vi.fn();
    const throttled = throttle(fn, 300);

    throttled();
    vi.advanceTimersByTime(300);
    throttled();
    expect(fn).toHaveBeenCalledTimes(2);
  });
});

// ---------------------------------------------------------------------------
// sleep
// ---------------------------------------------------------------------------

describe("sleep", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("resolves after the given number of milliseconds", async () => {
    let resolved = false;
    sleep(500).then(() => {
      resolved = true;
    });

    vi.advanceTimersByTime(499);
    await Promise.resolve(); // flush micro-task queue
    expect(resolved).toBe(false);

    vi.advanceTimersByTime(1);
    await Promise.resolve();
    expect(resolved).toBe(true);
  });

  it("resolves immediately for 0 ms", async () => {
    let resolved = false;
    sleep(0).then(() => {
      resolved = true;
    });

    vi.advanceTimersByTime(0);
    await Promise.resolve();
    expect(resolved).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// generateId
// ---------------------------------------------------------------------------

describe("generateId", () => {
  it("returns a string beginning with the default prefix", () => {
    const id = generateId();
    expect(id.startsWith("id-")).toBe(true);
  });

  it("returns a string beginning with a custom prefix", () => {
    const id = generateId("tx");
    expect(id.startsWith("tx-")).toBe(true);
  });

  it("generates unique values across consecutive calls", () => {
    const ids = Array.from({ length: 50 }, () => generateId());
    expect(new Set(ids).size).toBe(50);
  });

  it("produces an id with a non-empty random suffix", () => {
    const id = generateId("pfx");
    const suffix = id.slice("pfx-".length);
    expect(suffix.length).toBeGreaterThan(0);
  });
});
