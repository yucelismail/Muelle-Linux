// KWin script, loaded at run time by the dock (org.kde.kwin.Scripting
// loadScript, then start); KWin forgets it when it exits. The loader replaces
// @PID@ (the dock's process), @NAME@ (the script's plugin name), @TAKE@ and
// @GIVE@ (take.js and give.js as JavaScript strings).
//
// - Holds the bottom Plasma panels below all outputs, because an auto-hide
//   panel still opens when the pointer pushes the edge the dock lives on.
// - Runs take.js, and again when the panel is placed anew: Plasma rereads the
//   user's mode when the shell restarts or the resolution changes.
// - When the dock's last surface is gone, for whatever reason, runs give.js
//   and unloads itself. KWin does this, so it also works after `kill -9`.
var PID = @PID@, holding = true;

function later(ms, run) {
  var timer = new QTimer();
  timer.singleShot = true;
  timer.interval = ms;
  timer.timeout.connect(run);
  return timer;
}
function evaluate(script, done) {
  callDBus("org.kde.plasmashell", "/PlasmaShell", "org.kde.PlasmaShell", "evaluateScript", script, done);
}
function isPanel(w) { return w.dock && w.resourceClass === "plasmashell"; }
function move(w, y) {
  var g = w.frameGeometry;
  w.frameGeometry = { x: g.x, y: y, width: g.width, height: g.height };
}
function bottom(w) { var o = w.output.geometry; return o.y + o.height; }

var take = later(500, function () { if (holding) evaluate("@TAKE@", function () {}); });
var check = later(300, function () {
  if (workspace.windowList().some(function (w) { return w.pid === PID; })) return;
  holding = false;
  workspace.windowList().filter(isPanel).forEach(function (w) {
    if (w.frameGeometry.y >= bottom(w)) move(w, bottom(w) - w.frameGeometry.height);
  });
  evaluate("@GIVE@", function () {});
  callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "unloadScript", "@NAME@", function () {});
});

function hold(w) {
  var g = w.frameGeometry;
  if (!holding || g.width <= g.height || g.y + g.height !== bottom(w)) return;
  var all = workspace.virtualScreenGeometry;
  move(w, all.y + all.height + 1000); // before KWin draws the next frame
  take.start();
}
function watch(w) {
  if (!isPanel(w)) return;
  hold(w);
  w.frameGeometryChanged.connect(function () { hold(w); });
}
workspace.windowList().forEach(watch);
workspace.windowAdded.connect(watch);
workspace.windowRemoved.connect(function (w) { if (w.pid === PID) check.start(); });
take.start();
check.start(); // the dock may be gone already
