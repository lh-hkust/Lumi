import { describe, expect, it } from "vitest";

import { normalizeEntry } from "@/lib/library";
import type { LibraryEntryDto } from "@/lib/library";

describe("normalizeEntry — hostile DTO samples", () => {
  it("fills missing fields with safe defaults (all-null payload)", () => {
    const result = normalizeEntry(null);
    expect(result.platform).toBe("");
    expect(result.work_id).toBe("");
    expect(result.author_name).toBe("");
    expect(result.author_id).toBeNull();
    expect(result.files).toEqual([]);
    expect(result.media_type).toBe("video");
    expect(result.mode).toBeNull();
  });

  it("handles undefined input (serde omitted the object)", () => {
    const result = normalizeEntry(undefined);
    expect(result.files).toEqual([]);
    expect(result.recorded_at).toBe("");
  });

  it("coerces null files array to empty array", () => {
    const raw = { files: null } as unknown as LibraryEntryDto;
    const result = normalizeEntry(raw);
    expect(result.files).toEqual([]);
  });

  it("coerces null/undefined nickname inside a file to safe defaults", () => {
    const raw = {
      platform: "douyin",
      work_id: "abc",
      author_name: "author",
      files: [{ path: null, size: null } as unknown as { path: string; size: number }],
    } as unknown as LibraryEntryDto;
    const result = normalizeEntry(raw);
    expect(result.files).toHaveLength(1);
    expect(result.files[0].path).toBe("");
    expect(result.files[0].size).toBe(0);
  });

  it("preserves valid fields (happy path)", () => {
    const raw = {
      platform: "douyin",
      work_id: "123",
      author_name: "alice",
      author_id: "sec_uid_1",
      title: "My Title",
      description: "desc",
      published_at: 1700000000,
      media_type: "image_gallery",
      mode: "post",
      recorded_at: "2024-01-01T00:00:00Z",
      files: [{ path: "a.jpg", size: 100 }],
    };
    const result = normalizeEntry(raw);
    expect(result.platform).toBe("douyin");
    expect(result.work_id).toBe("123");
    expect(result.files).toHaveLength(1);
    expect(result.files[0].path).toBe("a.jpg");
    expect(result.media_type).toBe("image_gallery");
  });
});
