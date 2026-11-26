// Shows what a Flutter app receives from a hardware keyboard and the
// pasteboard: the text and selection of a focused TextField, the last key
// event with its modifiers, how many key events arrived, what
// Clipboard.getData and Clipboard.hasStrings return, and how often a Control-K
// shortcut fired.
//
// The values are drawn as rows of grey cells in the safe area's top left
// corner, one 8-point cell per character, whose red, green, and blue channels
// all equal the character code. Unused cells are black.
// tests/flutter_keyboard.py reads the rows back from the frame.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const cell = 8.0;
const columns = 32;

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: KeyboardProbe()));
}

class RereadIntent extends Intent {
  const RereadIntent();
}

class KeyboardProbe extends StatefulWidget {
  const KeyboardProbe({super.key});

  @override
  State<KeyboardProbe> createState() => _KeyboardProbeState();
}

class _KeyboardProbeState extends State<KeyboardProbe> {
  final controller = TextEditingController();
  final focus = FocusNode();
  String lastKey = '-';
  int events = 0;
  String clipboard = '?';
  String hasStrings = '?';
  int shortcuts = 0;

  @override
  void initState() {
    super.initState();
    controller.addListener(() => setState(() {}));
    HardwareKeyboard.instance.addHandler(onKey);
    readClipboard();
  }

  @override
  void dispose() {
    HardwareKeyboard.instance.removeHandler(onKey);
    super.dispose();
  }

  Future<void> readClipboard() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final has = await Clipboard.hasStrings();
    setState(() {
      clipboard = data?.text ?? '-';
      hasStrings = has ? '1' : '0';
    });
  }

  bool onKey(KeyEvent event) {
    final keyboard = HardwareKeyboard.instance;
    final modifiers = [
      if (keyboard.isShiftPressed) 'S',
      if (keyboard.isControlPressed) 'C',
      if (keyboard.isAltPressed) 'A',
      if (keyboard.isMetaPressed) 'M',
    ].join();
    final character = event.character;
    final printable = character != null &&
        character.isNotEmpty &&
        character.codeUnitAt(0) >= 0x20 &&
        character.codeUnitAt(0) < 0x7f;
    setState(() {
      events++;
      if (event is KeyDownEvent) {
        lastKey = '${event.logicalKey.keyLabel},$modifiers,${printable ? character : ''}';
      }
    });
    return false;
  }

  String clip(String value) => value.length > columns - 1 ? value.substring(0, columns - 1) : value;

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final selection = controller.selection;
    final rows = [
      clip('t${controller.text}'),
      's${selection.baseOffset},${selection.extentOffset}',
      clip('d$lastKey'),
      'n$events',
      clip('c$clipboard'),
      'h$hasStrings',
      'x$shortcuts,${focus.hasFocus ? 1 : 0}',
    ];
    return Shortcuts(
      shortcuts: const {SingleActivator(LogicalKeyboardKey.keyK, control: true): RereadIntent()},
      child: Actions(
        actions: {
          RereadIntent: CallbackAction<RereadIntent>(
            onInvoke: (_) {
              setState(() => shortcuts++);
              readClipboard();
              return null;
            },
          ),
        },
        child: ColoredBox(
          color: const Color(0xFF101820),
          child: Padding(
            padding: media.padding + const EdgeInsets.all(cell),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                for (final row in rows)
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      for (var i = 0; i < columns; i++)
                        SizedBox.square(
                          dimension: cell,
                          child: ColoredBox(
                            color: i < row.length
                                ? Color.fromARGB(
                                    255, row.codeUnitAt(i), row.codeUnitAt(i), row.codeUnitAt(i))
                                : const Color(0xFF000000),
                          ),
                        ),
                    ],
                  ),
                const SizedBox(height: cell),
                Material(
                  color: const Color(0xFFFFFFFF),
                  child: TextField(
                    controller: controller,
                    focusNode: focus,
                    autofocus: true,
                    autocorrect: false,
                    enableSuggestions: false,
                    decoration: const InputDecoration(labelText: 'Type here'),
                  ),
                ),
                const SizedBox(height: cell),
                Row(
                  children: [
                    ElevatedButton(
                      onPressed: () => Clipboard.setData(const ClipboardData(text: 'from button')),
                      child: const Text('Copy'),
                    ),
                    const SizedBox(width: cell),
                    ElevatedButton(onPressed: readClipboard, child: const Text('Paste')),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
