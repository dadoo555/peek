# Peek

**Claude Code at a glance.** Peek is a tiny critter in your Windows taskbar that shows what your Claude Code chats are doing: working, done, or waiting for you. You can do other things and still see right away when Claude needs you.

<img src="docs/panel.png" alt="The Peek panel listing five chats" width="360">

## What you see

This is how it looks in the taskbar, here with one chat working (moving bar), one waiting (yellow dot) and one done (green dot):

<img src="docs/taskbar-context.png" alt="Peek at the right end of the Windows taskbar icons" width="640">

The critter changes with your chats:

<img src="docs/states.png" alt="The critter in its different states" width="560">

From left to right:

1. **Working**: the critter looks around and the bar moves. On Windows 11 the bar has your accent color.
2. **Waiting for you**: it hops and waves.
3. **Done**: a green dot means a chat finished recently.
4. **Mixed**: several chats at once. A yellow dot means one is waiting for you, a green dot that one is done.
5. **Idle**: grey and sleepy.

When a chat **finishes** or **asks you something**, the whole icon flashes for a few seconds, green for done and yellow for a question, so you don't miss it:

<img src="docs/done.png" alt="Done animation" width="440"><br>
<img src="docs/question.png" alt="Question animation" width="440">

And in the taskbar, right after a chat finished:

<img src="docs/taskbar-context-done.png" alt="Peek in the taskbar flashing green after a chat finished" width="640">

## Using it

- **Click the button** to see all chats.
- **Click a chat** to open it in the Claude app.
- **Hover over a chat and click ×** to remove it from the list. It comes back when that chat does something again.
- **Quit:** right-click the button › Close window.

## Install

1. Download **[Peek.exe](https://github.com/dadoo555/peek/releases/latest/download/Peek.exe)** from the [latest release](https://github.com/dadoo555/peek/releases/latest).
2. Double-click it and answer **Yes**. Peek installs itself to `%USERPROFILE%\.claude\peek`, connects to Claude Code, starts with Windows and adds itself to the Start menu, so you can also find it in Windows search.
3. Look for the critter in your taskbar. Chats that are already open show up with their next message.

Windows may warn "Windows protected your PC", because the exe is not signed. Click **More info › Run anyway**.

Peek keeps itself up to date: it checks GitHub for a new release after it starts and every 6 hours, and switches to it by itself while the panel is closed. Versions up to 0.1.5 can't do that yet, so run a newer `Peek.exe` once the same way.

To uninstall, run this command, then delete the folder:

```powershell
& "$env:USERPROFILE\.claude\peek\peek.exe" uninstall
```

## Good to know

- Peek works with the **Code** tab of the Claude desktop app and with Claude Code in a terminal. The regular Chat tab can't be tracked.
- To show the button on all your monitors, turn on Settings › Personalization › Taskbar › Taskbar behaviors › **Show my taskbar on all displays**.
- On taskbars that combine buttons (by default those of your other monitors), Windows shows only Peek's fixed app icon, without the animations. To get the live critter there too, set **Combine taskbar buttons and hide labels on other taskbars** to **When taskbar is full** or **Never** in the same place.
- If Peek is already running, opening it again from the Start menu opens its panel.

## More

Building, testing and how it works: see the **[developer guide](DEVELOPER.md)**.

License: [MIT](LICENSE)
