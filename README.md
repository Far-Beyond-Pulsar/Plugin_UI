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

## Keyboard and gamepad

One button of the game's widgets at a time can have the **focus**. It is drawn with the button's
Focused colour and focus ring (the designer's preview state **Focused** shows both).

| Input | What |
|-------|------|
| Arrows, D-pad, left stick | move to the nearest button that way |
| Tab, Shift+Tab | next and previous button in tree order |
| Enter, Space, the bottom face button | press the focused button, like a click |
| Escape, the right face button | `on_back` of the widget |

In the **UI** input mode (the *Set Input Mode* node) a button marked **Focused first** takes the
focus when its widget is shown, and the first of these keys takes it otherwise. In the **Game**
input mode nothing takes the focus by itself; a script can give it with *Set Focus*, and while a
button has it the keys move it, although the game still reads them too, so a menu should set the
UI input mode.

Each button says where a direction leads (**Up**, **Down**, **Left**, **Right**): another
button's name, `stop`, `wrap` (come back in from the far side) or empty (the nearest one). A
button with **Focusable** off is skipped. Buttons are the only widgets that can have the focus.

Scripts use *Set Focus*, *Clear Focus* and *Get Focus* on the widget component, the button
events **Focused** and **Unfocused**, and the component event *On Back*. Controllers are read by
the input plugin, so a project without it has the keyboard only.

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
