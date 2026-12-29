import { expect, it } from "vitest";
import { headingAt, isExternal, readPage, resolvePath } from "./pageLinks";
import type { Page } from "./types";

it("splits a page at its pictures and lists links in reading order", () => {
  const { parts, links } = readPage("Go [there](../a.md#x) or https://example.com.\n\n![A gate](art/gate.webp)\n\n[Ref][r] and ![small](i.png) inline.\n\n```\n![code](no.png)\n```\n\n[r]: other.md\n");
  expect(links).toEqual(["../a.md#x", "https://example.com", "other.md"]);
  expect(parts).toHaveLength(3);
  expect(parts[1]).toEqual({ image: "art/gate.webp", alt: "A gate" });
  expect((parts[2] as { text: string }).text).toContain("and small inline.");
  expect((parts[2] as { text: string }).text).toContain("![code](no.png)");
});
it("follows relative paths without leaving the import", () => {
  expect(resolvePath("docs/design/a.md", "../wiki/b%20c.md#part")).toEqual({ path: "docs/wiki/b c.md", anchor: "part" });
  expect(resolvePath("docs/a.md", "#here")).toEqual({ path: "docs/a.md", anchor: "here" });
  expect(resolvePath("docs/a.md", "../../../../etc/passwd").path).toBe("etc/passwd");
  expect(resolvePath("docs/a.md", "/root.md").path).toBe("root.md");
  expect([isExternal("https://a.b"), isExternal("//a.b"), isExternal("a.md"), isExternal("C:x")]).toEqual([true, true, false, true]);
});
it("finds a heading by GitHub's spelling of it", () => {
  const page = { headings: [{ id: "h1", level: 2, title: "Alone, or together?" }] } as Page;
  expect(headingAt(page, "alone-or-together")?.id).toBe("h1");
  expect(headingAt(page, "h1")?.id).toBe("h1");
  expect(headingAt(page, "gone")).toBeUndefined();
});
