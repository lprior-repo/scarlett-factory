// `node:path` for plugin modules, POSIX semantics. Plugins run without a process object, so
// `resolve` only accepts paths that are already absolute.

function requireString(value, name) {
	if (typeof value !== "string") {
		throw new TypeError(`The "${name}" argument must be of type string. Received ${typeof value}`);
	}
}

function normalize(path) {
	requireString(path, "path");
	if (path === "") return ".";
	const absolute = path.startsWith("/");
	const trailing = path.endsWith("/");
	const parts = [];
	for (const segment of path.split("/")) {
		if (segment === "" || segment === ".") continue;
		if (segment === "..") {
			if (parts.length > 0 && parts[parts.length - 1] !== "..") parts.pop();
			else if (!absolute) parts.push("..");
		} else {
			parts.push(segment);
		}
	}
	let body = parts.join("/");
	if (body === "" && !absolute) body = ".";
	if (body !== "" && trailing) body += "/";
	return absolute ? `/${body}` : body;
}

function join(...segments) {
	for (const segment of segments) requireString(segment, "path");
	const joined = segments.filter((segment) => segment !== "").join("/");
	return joined === "" ? "." : normalize(joined);
}

function resolve(...segments) {
	for (const segment of segments) requireString(segment, "path");
	let resolved = "";
	for (let index = segments.length - 1; index >= 0 && !resolved.startsWith("/"); index--) {
		if (segments[index] !== "") resolved = resolved === "" ? segments[index] : `${segments[index]}/${resolved}`;
	}
	if (!resolved.startsWith("/")) {
		throw new Error("path.resolve needs an absolute path: plugins have no working directory");
	}
	const normalized = normalize(resolved);
	return normalized.length > 1 && normalized.endsWith("/") ? normalized.slice(0, -1) : normalized;
}

function isAbsolute(path) {
	requireString(path, "path");
	return path.startsWith("/");
}

function stripTrailingSlashes(path) {
	let end = path.length;
	while (end > 1 && path[end - 1] === "/") end--;
	return path.slice(0, end);
}

function dirname(path) {
	requireString(path, "path");
	if (path === "") return ".";
	const trimmed = stripTrailingSlashes(path);
	const index = trimmed.lastIndexOf("/");
	if (index === -1) return ".";
	if (index === 0) return "/";
	return trimmed.slice(0, index);
}

function basename(path, suffix) {
	requireString(path, "path");
	const trimmed = stripTrailingSlashes(path);
	const base = trimmed.slice(trimmed.lastIndexOf("/") + 1);
	if (suffix !== undefined && base !== suffix && base.endsWith(suffix)) {
		return base.slice(0, base.length - suffix.length);
	}
	return base;
}

function extname(path) {
	const base = basename(path);
	if (base === "..") return "";
	const index = base.lastIndexOf(".");
	return index <= 0 ? "" : base.slice(index);
}

const path = {
	sep: "/",
	delimiter: ":",
	normalize,
	join,
	resolve,
	isAbsolute,
	dirname,
	basename,
	extname,
};

export const sep = path.sep;
export const delimiter = path.delimiter;
export { normalize, join, resolve, isAbsolute, dirname, basename, extname };
export default path;
