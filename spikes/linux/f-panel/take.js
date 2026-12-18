// PlasmaShell script (org.kde.PlasmaShell.evaluateScript): hides the bottom
// panels of the running shell without changing the user's settings file.
//
// Setting `hiding` also writes `panelVisibility` to the shell's shared
// configuration object, which reaches the disk seconds later. Putting the
// user's value back in the same call means the file never holds ours. So the
// user's setting stays in its own place: there is no backup to keep.
// Running it again changes nothing.
panels().forEach(function (panel) {
  if (panel.location !== "bottom") return;
  var view = ConfigFile(ConfigFile("plasmashellrc", "PlasmaViews"), "Panel " + panel.id);
  var set = view.keyList.indexOf("panelVisibility") >= 0;
  var value = view.readEntry("panelVisibility");
  panel.hiding = "autohide";
  if (set) view.writeEntry("panelVisibility", value);
  else view.deleteEntry("panelVisibility");
});
