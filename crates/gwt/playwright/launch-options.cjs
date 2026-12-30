// Playwright replaces launchOptions in test.use(), including its args.
// Register once per worker and keep the same marker in every launch profile.
const { watchChromium } = require("./browser-guard.cjs");
const owner = watchChromium();
const offscreen = "--window-position=-32000,-32000";

exports.desktop = { args: [offscreen, owner] };

exports.inventory = {
  args: [
    offscreen,
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-background-timer-throttling",
    owner,
  ],
};

exports.backpressure = {
  args: [owner],
  // Exercise Chromium's native background policy, which automation disables.
  ignoreDefaultArgs: ["--disable-background-timer-throttling", "--disable-renderer-backgrounding"],
};
