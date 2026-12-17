# The macOS installer window, for dmgbuild: Orbit on the left, Applications on the right.
#   dmgbuild -s packaging/macos/dmg.py -D app=<Orbit.app> Orbit <file.dmg>
app = defines["app"]
format = "UDZO"
files = [app]
symlinks = {"Applications": "/Applications"}
icon = "apps/desktop/assets/orbit.icns"
background = "packaging/macos/background.tiff"
window_rect = ((200, 160), (640, 400))
icon_size = 112
text_size = 13
icon_locations = {"Orbit.app": (170, 190), "Applications": (470, 190)}
