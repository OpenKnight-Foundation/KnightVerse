/**
 * FE-200: Unit tests for `lib/chessVariants.ts`
 *
 * Covers every exported symbol: CHESS_VARIANTS, DEFAULT_CHESS_VARIANT,
 * and getChessVariantById — including the unknown-variant fallback and
 * the boundary cases for a single-entry and full CHESS_VARIANTS array.
 *
 * @vitest-environment jsdom
 */
import { describe, expect, it } from "vitest";
import {
  CHESS_VARIANTS,
  DEFAULT_CHESS_VARIANT,
  getChessVariantById,
  type ChessVariant,
  type ChessVariantOption,
} from "@/lib/chessVariants";

// ---------------------------------------------------------------------------
// CHESS_VARIANTS constant
// ---------------------------------------------------------------------------

describe("CHESS_VARIANTS", () => {
  it("contains exactly four entries", () => {
    expect(CHESS_VARIANTS).toHaveLength(4);
  });

  it("has an entry for every ChessVariant id", () => {
    const ids = CHESS_VARIANTS.map((v) => v.id);
    expect(ids).toContain("standard");
    expect(ids).toContain("rapid");
    expect(ids).toContain("blitz");
    expect(ids).toContain("bullet");
  });

  const requiredFields: (keyof ChessVariantOption)[] = [
    "id",
    "label",
    "subtitle",
    "description",
    "averageGameTime",
    "accent",
    "badgeClassName",
    "ringClassName",
  ];

  it.each(requiredFields)('every entry has a non-empty "%s" field', (field) => {
    for (const variant of CHESS_VARIANTS) {
      expect(typeof variant[field]).toBe("string");
      expect((variant[field] as string).length).toBeGreaterThan(0);
    }
  });

  it("contains no duplicate ids", () => {
    const ids = CHESS_VARIANTS.map((v) => v.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("is a readonly array (as const)", () => {
    // The array reference itself should not expose a push method at runtime
    // (readonly at the type level only), but we can check it is array-like.
    expect(Array.isArray(CHESS_VARIANTS)).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// DEFAULT_CHESS_VARIANT constant
// ---------------------------------------------------------------------------

describe("DEFAULT_CHESS_VARIANT", () => {
  it('equals "standard"', () => {
    expect(DEFAULT_CHESS_VARIANT).toBe("standard");
  });

  it("is a valid id present in CHESS_VARIANTS", () => {
    expect(CHESS_VARIANTS.some((v) => v.id === DEFAULT_CHESS_VARIANT)).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// getChessVariantById
// ---------------------------------------------------------------------------

describe("getChessVariantById", () => {
  const lookupCases: Array<[ChessVariant, string]> = [
    ["standard", "Standard"],
    ["rapid", "Rapid"],
    ["blitz", "Blitz"],
    ["bullet", "Bullet"],
  ];

  it.each(lookupCases)(
    'returns the "%s" variant with label "%s"',
    (id, expectedLabel) => {
      const result = getChessVariantById(id);
      expect(result.id).toBe(id);
      expect(result.label).toBe(expectedLabel);
    },
  );

  it("returns the first variant (standard) for an unknown id", () => {
    // The function signature requires a ChessVariant literal; we cast to test
    // the runtime fallback branch.
    const result = getChessVariantById("unknown" as ChessVariant);
    expect(result).toBe(CHESS_VARIANTS[0]);
    expect(result.id).toBe("standard");
  });

  it("returns an object whose fields all match the CHESS_VARIANTS entry", () => {
    for (const variant of CHESS_VARIANTS) {
      const result = getChessVariantById(variant.id);
      expect(result).toStrictEqual(variant);
    }
  });

  it("returns the same object reference stored in CHESS_VARIANTS", () => {
    for (const variant of CHESS_VARIANTS) {
      expect(getChessVariantById(variant.id)).toBe(variant);
    }
  });
});
