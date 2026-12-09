// Ycode's accessibility fixture: widgets whose semantics the simulator reads
// through the UIAccessibility protocol (tests/flutter_semantics.py). It has a
// header, a counter text with an identifier, labelled buttons, a text field,
// a checkbox, a switch, and an image, and its background turns green after
// the first tap on "Add one" so screenshots show the change too.
import 'package:flutter/material.dart';

void main() => runApp(const SemanticsFixture());

class SemanticsFixture extends StatelessWidget {
  const SemanticsFixture({super.key});

  @override
  Widget build(BuildContext context) => const MaterialApp(
        debugShowCheckedModeBanner: false,
        home: SemanticsPage(),
      );
}

class SemanticsPage extends StatefulWidget {
  const SemanticsPage({super.key});

  @override
  State<SemanticsPage> createState() => _SemanticsPageState();
}

class _SemanticsPageState extends State<SemanticsPage> {
  int _taps = 0;
  bool _accepted = false;
  bool _notifications = true;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: _taps > 0 ? const Color(0xff2e7d32) : Colors.white,
      appBar: AppBar(title: const Text('Semantics fixture')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Semantics(
            identifier: 'tap-count',
            child: Text('Taps: $_taps', style: const TextStyle(fontSize: 24)),
          ),
          const SizedBox(height: 12),
          ElevatedButton(
            onPressed: () => setState(() => _taps++),
            child: const Text('Add one'),
          ),
          const SizedBox(height: 12),
          OutlinedButton(
            onPressed: () => setState(() => _taps = 0),
            child: const Text('Reset'),
          ),
          const SizedBox(height: 12),
          const TextField(
            decoration: InputDecoration(labelText: 'Name', hintText: 'Your name'),
          ),
          CheckboxListTile(
            title: const Text('Accept terms'),
            value: _accepted,
            onChanged: (value) => setState(() => _accepted = value ?? false),
          ),
          SwitchListTile(
            title: const Text('Notifications'),
            value: _notifications,
            onChanged: (value) => setState(() => _notifications = value),
          ),
          Semantics(
            image: true,
            label: 'Logo',
            child: const SizedBox(width: 48, height: 48, child: ColoredBox(color: Colors.blue)),
          ),
        ],
      ),
    );
  }
}
