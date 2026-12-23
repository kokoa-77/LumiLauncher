import { describe, expect, it } from "vitest";
import { parseResourceUrl } from "./parseResourceUrl";

describe("parseResourceUrl", () => {
  it("parses all supported Modrinth project URLs and trailing subpaths", () => {
    expect(parseResourceUrl("https://modrinth.com/mod/sodium")).toEqual({
      source: "modrinth",
      kind: "mod",
      projectId: "sodium",
      canonicalUrl: "https://modrinth.com/mod/sodium",
    });
    expect(
      parseResourceUrl("https://www.modrinth.com/modpack/fabulously-optimized/versions"),
    ).toEqual({
      source: "modrinth",
      kind: "modpack",
      projectId: "fabulously-optimized",
      canonicalUrl: "https://modrinth.com/modpack/fabulously-optimized",
    });
    expect(parseResourceUrl("http://modrinth.com/resourcepack/stay-true/gallery")?.kind).toBe(
      "resourcePack",
    );
    expect(parseResourceUrl("https://modrinth.com/shader/makeup-ultra-fast-shaders")?.kind).toBe(
      "shader",
    );
    expect(parseResourceUrl("https://modrinth.com/datapack/terralith/changelog")?.kind).toBe(
      "datapack",
    );
    expect(parseResourceUrl("https://modrinth.com/mod/AANobbMI")?.projectId).toBe("AANobbMI");
  });

  it("parses all supported CurseForge project URLs and trailing subpaths", () => {
    expect(
      parseResourceUrl("https://www.curseforge.com/minecraft/mc-mods/sodium/files/12345"),
    ).toEqual({
      source: "curseForge",
      kind: "mod",
      projectId: "sodium",
      canonicalUrl: "https://www.curseforge.com/minecraft/mc-mods/sodium",
    });
    expect(
      parseResourceUrl("https://curseforge.com/minecraft/modpacks/all-the-mods-10")?.kind,
    ).toBe("modpack");
    expect(
      parseResourceUrl("https://legacy.curseforge.com/minecraft/texture-packs/faithful-32x")?.kind,
    ).toBe("resourcePack");
    expect(parseResourceUrl("https://www.curseforge.com/minecraft/shaders/bsl-shaders")?.kind).toBe(
      "shader",
    );
    expect(parseResourceUrl("https://www.curseforge.com/minecraft/worlds/skyblock")?.kind).toBe(
      "map",
    );
    expect(
      parseResourceUrl("https://www.curseforge.com/minecraft/data-packs/demo-pack")?.kind,
    ).toBe("datapack");
  });

  it("rejects non-matching hosts, unsupported types, traversal, and plain text", () => {
    expect(parseResourceUrl("sodium")).toBeNull();
    expect(parseResourceUrl("javascript:alert(1)")).toBeNull();
    expect(parseResourceUrl("https://evil-modrinth.com/mod/sodium")).toBeNull();
    expect(parseResourceUrl("https://modrinth.com.evil.org/mod/sodium")).toBeNull();
    expect(parseResourceUrl("https://modrinth.com/plugin/essentialsx")).toBeNull();
    expect(parseResourceUrl("https://modrinth.com/mod/..")).toBeNull();
    expect(parseResourceUrl("https://modrinth.com/mod/a..b")).toBeNull();
    expect(parseResourceUrl("https://www.curseforge.com/wow/addons/dbm")).toBeNull();
    expect(parseResourceUrl("https://www.curseforge.com/minecraft/mc-mods/bad slug")).toBeNull();
  });
});
