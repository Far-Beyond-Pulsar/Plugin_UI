# UI

Build menus and on-screen displays such as health bars, in a visual editor. Widgets can be drawn on the screen or in the world.

## Getting started

1. In **Files**, right-click and choose **New > UI > Widget**.
2. Drag parts from the **Palette** onto the **Designer** and set them in **Details**.
3. Show it with a **WidgetComponent**.

The [game UI guide](https://github.com/Far-Beyond-Pulsar/docs/blob/main/public/docs/guides/game-dev/game-ui.md) walks through a first HUD.

## What you need

Pulsar. The plugin comes with the engine and is on by default, so there is nothing to install. A project can turn it off in its `Pulsar.toml`:

```toml
[plugins]
"pulsar.ui" = false
```

- For gamepad control of widgets, the Input plugin.

## Widgets and identity

A widget is a tree of nodes: **panels** that arrange children (canvas, vertical/horizontal box,
overlay, grid, wrap box, scroll box, size box, scale box, border), **leaves** that draw something
(text, image, button, check box, slider, progress bar, ring progress, path, text input, combo box, spacer), a **named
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
**Get** node for each, next to the events of the buttons and controls. A node holds the parameter's
permanent id, so renaming it breaks nothing; removing or retyping it is a
compile error. A two-number parameter reads as a `Vec2`, and a margins
parameter as a `Vec4` in the order the Details panel lists its four numbers
(left, top, right and bottom for a padding). Hand-written code names a parameter by name or by `#<id>`. A widget node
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

## Controls

A slider, a check box, a text input, a combo box and a scroll box hold a value the player changes with the mouse, the
keyboard or a gamepad (`asset/src/controls.rs`, `component/src/controls.rs`,
`component/src/interaction.rs` and its folder, `component/src/field.rs`).

| Control | Events | Script methods |
|---------|--------|----------------|
| Slider | **Changed** (`value`) all along a drag, **Committed** when let go | `set_slider_value`, `get_slider_value` |
| Check box | **Changed** (`checked`) | `set_checked`, `is_checked` |
| Text input | **Changed** (`text`) at each edit, **Committed** on Enter or when left | `set_input_text`, `get_input_text` |
| Combo box | **Changed** (`index`, from 0; -1 for none) | `set_selected_option`, `get_selected_option` |
| Scroll box | **Changed** (`offset`) as it scrolls | `set_scroll_offset`, `get_scroll_offset` |

A control whose value is linked to a parameter sets that parameter. The value of any other is
held by the component while it lives and is not saved. Setting one from a script raises no event.
A text input has no input method editor (IME) support, and a scroll box is not scrolled by dragging
its content.

Game code in Rust reads what happened in the last frame with `WidgetComponent::events`
(`component/src/happened.rs`).

A widget in the world is not pressed through walls: a collider (or ground) of the physics plugin
between the camera and the widget takes the pointer, except the collider of the widget's own object,
triggers and a collider the camera is inside of (`component/src/interaction/sight.rs`). Something
drawn without a collider hides the widget but does not stop a press, and without a running
simulation nothing does.

## Text size

A player can make the interface and the subtitle larger or smaller, apart from each other. The
settings are `accessibility.interface_scale` (0.75 to 1.5) and `accessibility.subtitle_scale`
(0.75 to 2), chosen with *Set Graphics Number*, kept with *Save Graphics Options* and put back
with *Reset Graphics Options*. The interface size scales a screen widget whole, text and controls
together, as the project's UI Scale does; widgets in the world keep their size. The project's own
values are under **Project Settings > Accessibility**.

## Keyboard and gamepad

One button or control of the game's widgets at a time can have the **focus**. It is drawn with its
focus ring, and a button with its Focused colour (the designer's preview state **Focused** shows
both).

| Input | What |
|-------|------|
| Arrows, D-pad, left stick | move to the nearest button or control that way; along a slider, move the slider |
| Tab, Shift+Tab | next and previous button or control in tree order |
| Enter, Space, the bottom face button | press the focused button, tick the focused check box or open the focused combo box, like a click |
| Page Up, Page Down, the right stick | scroll a scroll box |
| Escape, the right face button | `on_back` of the widget |

In the **UI** input mode (the *Set Input Mode* node) a button marked **Focused first** takes the
focus when its widget is shown, and the first of these keys takes it otherwise. In the **Game**
input mode nothing takes the focus by itself; a script can give it with *Set Focus*, and while a
button has it the keys move it, although the game still reads them too, so a menu should set the
UI input mode.

When a sub-menu closes, the focus goes back to the button it was opened from, whether the
sub-menu was drawn over that menu or took its place. A sub-menu opened again starts at its own
Focused first button, and leaving the UI input mode or closing every menu forgets the way back
(`component/src/interaction/memory.rs`).

Each button says where a direction leads (**Up**, **Down**, **Left**, **Right**): another
button's name, `stop`, `wrap` (come back in from the far side) or empty (the nearest one). A
button with **Focusable** off is skipped. Controls have the same settings. While a text input has
the focus the keyboard types into it: only Tab, Escape, and Up and Down move on. An open list takes
the keys first, and back only closes it. A scroll box scrolls to what gets the focus.

Scripts use *Set Focus*, *Clear Focus* and *Get Focus* on the widget component, the button
events **Focused** and **Unfocused**, and the component event *On Back*. Controllers are read by
the input plugin, so a project without it has the keyboard only.

## Paths

A **Path** draws a line along SVG path data (`widget_asset::path`): cubic Bézier curves with an anchor at
each end, cut to a part of its length (`trim_start`, `trim_end`, `trim_offset`) and coloured flat, over its
box or along itself. Any node can follow one: `follow_path` names it, `follow_at` is how far along and
`follow_turn` turns the node with it. Renaming a path renames it in what follows it.

In the designer, the points of a selected path are dragged (`editor::designer::points`): the command key
bends the path at an anchor, a double click on the line adds one, and an Alt click or Delete removes one.

## Animations

A `.widget` holds named animations: tracks of keys that change properties, layout and parameters over
time, and markers. The keys and their curves are the engine's (`pulsar_keyframes`), the ones a
sequence has. A file with an animation is written as format 2, and one without stays format 1. One
whose tracks move parts one after another is format 3, which older builds refuse rather than show wrongly.

- `widget_asset::model::animation` is the model: what can be animated, `posed` (the widget at a time),
  `edit_at` (an edit at a time, which becomes keys) and the playhead. The editor and the runtime use
  the same evaluation.
- A track can move the letters, words or lines of a text, or the children of a container, one after
  another (`Track::each`). `widget_asset::parts` cuts the text and places each glyph for the game and the
  designer alike.
- A text shows the property `number` in place of `{number}`, so a track on it counts.
- `widget_component::animation` plays them. A frame in which nothing plays reads no component.
- Scripts use *Play*, *Pause*, *Stop*, *Seek* and *Set Speed* on the widget component. The end and each
  marker raise an event, `widget::<widget id>.anim.<animation id>.finished` and `.marker.<marker id>`.
- A widget also plays the animations of the widgets it instances, at any depth, each on its own
  instance. Their autoplay ones start with it. A script names one by the instances down to it
  (`Panel/Bar/Pulse`), and the palette offers their calls and events under the instance's name;
  the events are `widget::<widget id>.anim.<instance node ids>_<animation id>.finished` and
  `.marker.<marker id>`. The Timeline previews only the open widget's own animations.

## The editor

| Panel | What |
|-------|------|
| Designer | the widget drawn on a screen of any preview size/scale; select, move, resize, marquee, snap, align, drag-and-drop, zoom/pan, safe zone, button-state preview |
| Palette / Widgets | kinds of widget to add; the project's widgets to nest |
| Hierarchy | outline with rename, reorder/reparent by drag, hide/lock, search, context menu |
| Details | schema-driven properties, layout (anchor picker), instance parameters, widget settings |
| Parameters | declare parameters and see what they drive |
| Timeline | the animations: tracks and keys on the shared time surface (`ui::timeline`), markers, easing, moving parts one after another, Auto Key, preview in the designer |
| Issues | validation with one-click repairs |

Every edit is one undo step (a whole drag is one). The designer paints through GPUI's renderer
from a plain display list, so the layers below `editor` are GPUI-free and usable by a runtime:
`model` -> `library` -> `resolve` -> `layout` -> `display`.

## For developers

`pulsar.ui` is a plugin of [Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native), vendored at `plugins/vendor/ui_editor`. The crate names and source paths in the sections above are in this repository.
