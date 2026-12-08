import { describe, expect, it } from "vitest";

import { normalizeAccountRecord } from "@/lib/accounts";
import type { AccountRecord } from "@/lib/accounts";

describe("normalizeAccountRecord — hostile DTO samples", () => {
  it("fills missing fields with safe defaults (null payload)", () => {
    const result = normalizeAccountRecord(null);
    expect(result.account_id).toBe("");
    expect(result.platform).toBe("");
    expect(result.label).toBe("");
    expect(result.status).toBe("aborted");
    expect(result.created_at).toBe("");
    expect(result.last_validated_at).toBeNull();
    expect(result.last_used_at).toBeNull();
  });

  it("coerces an unknown status enum value to 'aborted'", () => {
    const raw = { status: "unknown_weird_value" } as unknown as AccountRecord;
    const result = normalizeAccountRecord(raw);
    expect(result.status).toBe("aborted");
  });

  it("preserves a valid active status (happy path)", () => {
    const raw = {
      account_id: "acc1",
      platform: "douyin",
      label: "My Account",
      status: "active",
      created_at: "2024-01-01T00:00:00Z",
      last_validated_at: "2024-01-02T00:00:00Z",
      last_used_at: "2024-01-03T00:00:00Z",
    };
    const result = normalizeAccountRecord(raw);
    expect(result.status).toBe("active");
    expect(result.account_id).toBe("acc1");
    expect(result.label).toBe("My Account");
  });
});
