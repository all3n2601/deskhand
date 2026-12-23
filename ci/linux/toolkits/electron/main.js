// Minimal Electron app for the toolkit matrix (ci/linux-atspi-toolkits.sh electron): one window showing
// index.html, with accessibility forced on (a real desktop turns it on when an assistive technology connects).
const { app, BrowserWindow } = require("electron");

app.setName("deskhand-fixture");
app.commandLine.appendSwitch("force-renderer-accessibility");
app.commandLine.appendSwitch("disable-gpu");

app.whenReady().then(() => {
  app.setAccessibilitySupportEnabled(true);
  const win = new BrowserWindow({ width: 560, height: 760, title: "fixture", webPreferences: { sandbox: true } });
  win.loadFile("index.html");
  // the page title would replace the window title; the fixture is always called "fixture"
  win.on("page-title-updated", (e) => e.preventDefault());
});
app.on("window-all-closed", () => app.quit());
