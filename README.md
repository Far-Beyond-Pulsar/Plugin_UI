# Widget editor (`ui_editor_plugin`)

The `.widget` asset and a WYSIWYG editor for building user interfaces.

## Widgets and identity

A widget is a tree of nodes: **panels** that arrange children (canvas, vertical/horizontal box,
overlay, grid, wrap box, scroll box, size box, scale box, border), **leaves** that draw something
(text, image, button, check box, slider, progress bar, ring progress, text input, combo box, spacer), a **named
slot** (a hole users of the widget can fill) and **widget** nodes, which are *other widgets*.

Widgets refer to each other by **id**, a UUID stored inside the file (`"id"`). Never by name or
path, so renaming or moving a widget file breaks nothing; the next scan finds it at its new
place. Two more ids are stable the same way: node ids (parameters point at nodes by id) and
parameter ids (instances set parameters by id, so renaming a parameter is safe).

- A file with no id (a new one from the template, or hand-made) is given one the first time it is
  opened, and the id is written at once.
- A copied file has its original's id. The library reports the id as **ambiguous** and the editor
  offers *Give this widget a new id*; nothing guesses which copy is meant.
- Deleted widgets leave a placeholder showing the name they had, never silently vanish.
- Cycles (a widget inside itself, directly or through others) are refused when adding and flagged
  in Issues.

Images are referenced by project-relative path: the engine has no id service for file assets yet.

## Parameters and slots

A widget can declare **parameters** (typed values) that drive node properties.
The parameters are what a script can reach: Blueprint offers a **Set** and a
**Get** node for each, next to the button events. A node holds the parameter's
permanent id, so renaming it breaks nothing; removing or retyping it is a
compile error. Margins have no script method, so they get no node, and the
two-number getter is not yet visible to scripts, so there is only a Set node
for it. Hand-written code names a parameter by name or by `#<id>`. A widget node
sets them per instance, or passes one of its own parameters through. A **named slot** is filled
with the children of the widget node that uses it.

## Languages

The texts of widgets and subtitles are looked up in the game's translations
(`pulsar_localization`) as a widget is resolved (`component/src/language.rs`):
a text, a check box's label, an input's hint and each option of a combo box. The
file and the component's parameters keep the text as written. Each of these
nodes has **Translate** to leave its text alone.

`fonts/` has a font for each script the fonts in `text/fonts/` lack, named by
language. Only the editor links them; packaging copies those of the game's
languages. The page on translated games in the engine documentation
(`gameplay/localization.md`) has the design and the sizes.

## The editor

| Panel | What |
|-------|------|
| Designer | the widget drawn on a screen of any preview size/scale; select, move, resize, marquee, snap, align, drag-and-drop, zoom/pan, safe zone, button-state preview |
| Palette / Widgets | kinds of widget to add; the project's widgets to nest |
| Hierarchy | outline with rename, reorder/reparent by drag, hide/lock, search, context menu |
| Details | schema-driven properties, layout (anchor picker), instance parameters, widget settings |
| Parameters | declare parameters and see what they drive |
| Issues | validation with one-click repairs |

Every edit is one undo step (a whole drag is one). The designer paints through GPUI's renderer
from a plain display list, so the layers below `editor` are GPUI-free and usable by a runtime:
`model` -> `library` -> `resolve` -> `layout` -> `display`.
