// Shows what a Flutter app sees of the on-screen keyboard: the bottom view
// inset (MediaQuery.viewInsets), the text typed into its fields, how often the
// return key submitted the first field and whether it has the focus, and the
// UIKit keyboard notifications with their userInfo, which the app's native
// side (flutter_soft_keyboard.m) forwards over the "ycode/soft_keyboard"
// channel. A green bar sits at the bottom of the Scaffold's body, so it moves
// up above the keyboard when the Scaffold resizes.
//
// The values are drawn as rows of grey cells in the safe area's top left
// corner, one 8-point cell per character, whose red, green, and blue channels
// all equal the character code. Unused cells are black.
// tests/flutter_soft_keyboard.py reads the rows back from the frame.
//
// The SOFT_KEYBOARD_SCENE environment variable (through the native side) picks
// a field to focus at launch: `focus` (the first field), `plain` (no
// autocorrection or suggestions), `number`, `email`, or `url`; add
// `landscape` to turn the app to landscape, as in `plain,landscape`; `switch`
// moves the focus to the number field two seconds later (`same`: to the email
// field, whose keyboard has the same height), `late` waits four seconds before
// the first focus (Apple's Simulator starts slowly), and `hide` takes the
// focus away two seconds later. The block observers' notification codes go
// in an eighth row, after `b`. The app
// prints the insets, so running it in Apple's Simulator measures the keyboard.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const cell = 8.0;
const columns = 32;
const fieldHeight = 48.0;
const channel = MethodChannel('ycode/soft_keyboard');

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: SoftKeyboardProbe()));
}

class SoftKeyboardProbe extends StatefulWidget {
  const SoftKeyboardProbe({super.key});

  @override
  State<SoftKeyboardProbe> createState() => _SoftKeyboardProbeState();
}

class _SoftKeyboardProbeState extends State<SoftKeyboardProbe> {
  final fields = [for (var i = 0; i < 5; i++) TextEditingController()];
  final focus = [for (var i = 0; i < 5; i++) FocusNode()];
  int submitted = 0;
  String codes = '';
  String blockCodes = '';
  String lastWill = '-';
  String lastDid = '-';
  String printed = '';

  @override
  void initState() {
    super.initState();
    for (final field in fields) {
      field.addListener(() => setState(() {}));
    }
    for (final node in focus) {
      node.addListener(() => setState(() {}));
    }
    channel.setMethodCallHandler((call) async {
      if (call.method == 'block') {
        setState(() => blockCodes += call.arguments as String);
      } else if (call.method == 'event') {
        final line = call.arguments as String;
        print('SOFTKB event $line');
        setState(() {
          codes += line[0];
          if ('CSH'.contains(line[0])) {
            lastWill = line;
          } else {
            lastDid = line;
          }
        });
      }
      return null;
    });
    applyScene();
  }

  Future<void> applyScene() async {
    final scene = ((await channel.invokeMethod<String>('scene')) ?? '').split(',');
    if (scene.contains('landscape')) {
      await SystemChrome.setPreferredOrientations([DeviceOrientation.landscapeLeft]);
    }
    if (scene.contains('late')) {
      await Future<void>.delayed(const Duration(seconds: 4));
    }
    const names = ['focus', 'plain', 'number', 'email', 'url'];
    for (var i = 0; i < names.length; i++) {
      if (scene.contains(names[i])) {
        // Give a rotation time to finish first.
        await Future<void>.delayed(const Duration(milliseconds: 500));
        focus[i].requestFocus();
      }
    }
    if (scene.contains('switch') || scene.contains('same')) {
      await Future<void>.delayed(const Duration(seconds: 2));
      focus[scene.contains('same') ? 3 : 2].requestFocus();
    }
    if (scene.contains('hide')) {
      await Future<void>.delayed(const Duration(seconds: 2));
      FocusManager.instance.primaryFocus?.unfocus();
    }
  }

  String clip(String value) => value.length > columns - 1 ? value.substring(value.length - columns + 1) : value;

  Widget field(int index, {TextInputType? type, bool plain = false}) => SizedBox(
        height: fieldHeight,
        child: TextField(
          controller: fields[index],
          focusNode: focus[index],
          keyboardType: type,
          autocorrect: !plain,
          enableSuggestions: !plain,
          textInputAction: index == 0 ? TextInputAction.done : null,
          onSubmitted: index == 0 ? (_) => setState(() => submitted++) : null,
          decoration: InputDecoration(isDense: true, hintText: 'Field $index'),
        ),
      );

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final inset = media.viewInsets.bottom;
    final line = 'inset=$inset padding=${media.padding} size=${media.size}';
    if (line != printed) {
      printed = line;
      print('SOFTKB $line');
    }
    final rows = [
      'i${inset.round()}',
      clip('t${fields[0].text}'),
      'a$submitted,${focus[0].hasFocus ? 1 : 0}',
      clip('n$codes'),
      clip(lastWill),
      clip(lastDid),
      clip('k${fields[2].text}'),
      clip('b$blockCodes'),
    ];
    return Scaffold(
      backgroundColor: const Color(0xFF101820),
      resizeToAvoidBottomInset: true,
      body: Padding(
        padding: EdgeInsets.only(top: media.padding.top),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.all(cell),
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
                                  ? Color.fromARGB(255, row.codeUnitAt(i), row.codeUnitAt(i), row.codeUnitAt(i))
                                  : const Color(0xFF000000),
                            ),
                          ),
                      ],
                    ),
                ],
              ),
            ),
            Expanded(
              child: Material(
                color: const Color(0xFFFFFFFF),
                child: ListView(
                  padding: EdgeInsets.zero,
                  children: [
                    field(0),
                    field(1, plain: true),
                    field(2, type: TextInputType.number),
                    field(3, type: TextInputType.emailAddress),
                    field(4, type: TextInputType.url),
                  ],
                ),
              ),
            ),
            Container(height: 24, color: const Color(0xFF00C000)),
          ],
        ),
      ),
    );
  }
}
