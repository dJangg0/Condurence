import { describe, expect, it } from "vitest";
import { isEnvFile } from "./envFile";

describe("isEnvFile", () => {
  it("accepts .env and .env.<name> at any depth", () => {
    for (const path of [".env", ".env.local", "api/.env", "a/b/.env.production"]) expect(isEnvFile(path)).toBe(true);
  });
  it("refuses everything else, so the rest of the Files view stays read-only", () => {
    for (const path of ["env", ".envrc", ".env.", "src/main.rs", "dir/.env/", "x.env", ".environment"]) {
      expect(isEnvFile(path)).toBe(false);
    }
  });
});
