// The workspace image row's pure parts (M4-001e): which version is newer than the default, what
// Settings says, and the list once a version is made the default.
import { expect, test } from "nsh/test";
import { imageLine, type ImageList, newerImage, withDefault } from "../hub";

const list: ImageList = {
  versions: [
    { tag: "2026.12.24-a111ccaea438", is_default: false },
    { tag: "2026.12.24-b74a8e1330c3", is_default: true },
  ],
  default: "2026.12.24-b74a8e1330c3",
};

test("the newest version is offered only when it is not the default", () => {
  expect(newerImage(list)?.tag).toBe("2026.12.24-a111ccaea438");
  expect(newerImage(withDefault(list, "2026.12.24-a111ccaea438"))).toBe(null);
  expect(newerImage({ versions: [], default: null })).toBe(null);
  // No default yet: the newest is offered.
  expect(newerImage({ versions: [list.versions[1]!], default: null })?.tag).toBe("2026.12.24-b74a8e1330c3");
});

test("what Settings says of the image", () => {
  expect(imageLine("checking")).toBe("Checking…");
  expect(imageLine("unknown")).toBe("Couldn't check the image versions.");
  expect(imageLine(list)).toBe("Default: 2026.12.24-b74a8e1330c3");
  expect(imageLine({ versions: [], default: null })).toBe("No image registered yet.");
  expect(imageLine({ versions: list.versions, default: null })).toBe("No default yet.");
});

test("withDefault moves the default to one version only", () => {
  const next = withDefault(list, "2026.12.24-a111ccaea438");
  expect(next.default).toBe("2026.12.24-a111ccaea438");
  expect(next.versions.map((v) => v.is_default)).toEqual([true, false]);
});
