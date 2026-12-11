const error = await import("./fixture_throwing_module.js").then(() => 'ok', e => e)
print('Got this error:', error.message)
