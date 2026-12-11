// Node preload for the original side of the OAuth complete replay: sends the token host's
// connections (port 443) to the fake upstream's TLS port on loopback. The host is not resolved
// through DNS or `/etc/hosts` (nsswitch consults systemd-resolved first, which would return the
// real address), so the socket host is rewritten too. undici's TLS connector calls `tls.connect`,
// which opens its socket through `net.Socket.prototype.connect`, so that is the hook; `servername`
// was already derived from the host before the redirect, so certificate and SNI checks see
// `console.anthropic.com`.
const net = require("node:net");
const TOKEN_HOST = "console.anthropic.com";
const tlsPort = Number(process.env.CONSOLE_TLS_PORT);
const originalConnect = net.Socket.prototype.connect;
net.Socket.prototype.connect = function (...args) {
  const [options] = args;
  if (options && typeof options === "object" && options.host === TOKEN_HOST && Number(options.port) === 443) {
    args[0] = { ...options, host: "127.0.0.1", port: tlsPort };
  }
  return originalConnect.apply(this, args);
};
