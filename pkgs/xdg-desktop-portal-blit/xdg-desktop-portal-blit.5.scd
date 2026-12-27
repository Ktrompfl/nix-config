xdg-desktop-portal-blit(5)

# NAME

xdg-desktop-portal-blit - configuration of the blit screen cast, screenshot and color picker portal

# DESCRIPTION

xdg-desktop-portal-blit reads _xdg-desktop-portal-blit/config_ from
_$XDG_CONFIG_HOME_ (by default _~/.config_), then from each directory in
_$XDG_CONFIG_DIRS_ (by default _/etc/xdg_). The file is read again for every
request, so changes apply without a restart.

The file consists of sections of _key_=_value_ lines; lines starting with *#*
are ignored. Each key is looked up first in the sections named after the entries
of _$XDG_CURRENT_DESKTOP_, then in *[default]*.

# OPTIONS

*chooser*=_command_
	Shell command that picks what to capture, see *CHOOSER*. Without one,
	requests that need a choice fail.

*max-fps*=_rate_
	Highest frame rate offered to screen cast consumers, from 1 to 1000.
	Default: 1000.

*screenshots*=_directory_
	Where screenshots are saved, as an absolute path or one starting with _~/_.
	Default: _$XDG_RUNTIME_DIR/xdg-desktop-portal-blit_, where screenshots
	older than five minutes are removed.

*log*=*error*|*warning*|*info*|*debug*
	How much to log to standard error. Default: *info*.

# CHOOSER

The chooser reads the candidates on standard input, one per line: a target, a
tab and a label. *BLIT_TYPES* lists the kinds of target it may answer with,
out of *output*, *toplevel*, *workspace*, *region* and *point*; picking a
color asks for a *point*. It prints one target
and exits with status 0, and any other status cancels the request. Anything
after a tab is ignored, so dmenu-like programs can print a candidate line as
it is.

*output:*_name_
	An output, by its wl_output name.

*toplevel:*_identifier_
	A window, by its ext-foreign-toplevel-list identifier.

*workspace:*_id_
	A workspace, by its ext-workspace id. Only offered by compositors that
	support blit-workspace-capture-v1, and for screenshots only while shown.

*region:*_x_,_y_,_width_,_height_++
_x_,_y_ _width_*x*_height_
	A rectangle in logical compositor coordinates; the second form is what
	*slurp*(1) prints. A screen cast accepts a region only if it covers
	exactly one output.

*point:*_x_,_y_
	A point in logical compositor coordinates, for picking a color. A region
	answered instead picks its top left corner, so *slurp -p* works as is.

*Monitor:* _name_++
*Window:* _identifier_
	The answers of choosers written for xdg-desktop-portal-wlr.

# EXAMPLE

```
[default]
chooser=fuzzel --dmenu
screenshots=~/Pictures/Screenshots

[sway]
chooser=case $BLIT_TYPES in point*) slurp -p ;; *) slurp -o ;; esac
```

# SEE ALSO

*xdg-desktop-portal*(1), *portals.conf*(5)
