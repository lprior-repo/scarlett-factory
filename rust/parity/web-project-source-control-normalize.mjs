import {readFileSync} from "node:fs";
const FIXTURE = /^5c000000-0000-4000-8000-[0-9a-f]{12}$/;
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
const TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;
const document = JSON.parse(readFileSync(0, "utf8"));
const ids = new Map();
function mask(value) {
  if (typeof value === "string") {
    if (TIME.test(value) && !/^2026-02-/.test(value)) return "<time>";
    return value.replace(UUID, (id) => {
      if (FIXTURE.test(id)) return id;
      if (!ids.has(id)) ids.set(id, `<uuid-${ids.size}>`);
      return ids.get(id);
    });
  }
  if (Array.isArray(value)) return value.map(mask);
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, mask(item)]));
  return value;
}
process.stdout.write(JSON.stringify(mask(document)));
