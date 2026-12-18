// PlasmaShell script: gives the bottom panels back, in the mode the user's
// configuration holds now (also one chosen while the panel was hidden). Safe
// to run at any time, also when nothing was taken.
//
// Do not read `panel.hiding` for this: Plasma 6.6.7 answers "none" for
// "windowsgobelow". The numbers are PanelView::VisibilityMode.
var modes = ["none", "autohide", "dodgewindows", "windowsgobelow"];
panels().forEach(function (panel) {
  if (panel.location !== "bottom") return;
  var view = ConfigFile(ConfigFile("plasmashellrc", "PlasmaViews"), "Panel " + panel.id);
  var set = view.keyList.indexOf("panelVisibility") >= 0;
  panel.hiding = modes[set ? Number(view.readEntry("panelVisibility")) : 0] || "none";
  if (!set) view.deleteEntry("panelVisibility");
});
