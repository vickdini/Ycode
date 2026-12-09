// Ycode's accessibility fixture: widgets whose semantics the simulator reads
// and acts on through the UIAccessibility protocol (tests/flutter_semantics.py).
// It has a header, a counter text with an identifier, labelled buttons, a
// text field, a checkbox, a switch, and an image, and its background turns
// green after the first tap on "Add one" so screenshots show the change too.
// Below them: a slider (increment and decrement), an area that answers only
// raw touches (activation falls back to a tap), a button that announces and
// updates a live region, a message with a custom action, a banner dismissed
// by the escape action, and 60 rows (scrolling and taps on rows off screen).
import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';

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
  double _volume = 50;
  int _touches = 0;
  String _status = 'idle';
  bool _archived = false;
  bool _bannerShown = true;
  int? _selectedRow;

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
          Semantics(
            label: 'Volume',
            child: Slider(
              value: _volume,
              max: 100,
              divisions: 10,
              onChanged: (value) => setState(() => _volume = value),
            ),
          ),
          Text('Volume is ${_volume.round()}'),
          // No semantics tap action: VoiceOver's activation taps it.
          Listener(
            onPointerUp: (_) => setState(() => _touches++),
            child: Semantics(
              container: true,
              label: 'Touch area, touched $_touches times',
              child: const SizedBox(height: 44, child: ColoredBox(color: Color(0xffeeeeee))),
            ),
          ),
          TextButton(
            onPressed: () {
              SemanticsService.announce('Saved your changes', TextDirection.ltr);
              setState(() => _status = 'saved');
            },
            child: const Text('Save'),
          ),
          Semantics(
            liveRegion: true,
            child: Text('Status: $_status'),
          ),
          Semantics(
            customSemanticsActions: {
              const CustomSemanticsAction(label: 'Archive'): () => setState(() => _archived = true),
            },
            child: ListTile(title: Text(_archived ? 'Message from Ada, archived' : 'Message from Ada')),
          ),
          if (_bannerShown)
            Semantics(
              container: true,
              label: 'Promotion banner',
              onDismiss: () => setState(() => _bannerShown = false),
              child: const SizedBox(height: 40, child: ColoredBox(color: Color(0xffffe082))),
            )
          else
            const Text('Banner dismissed'),
          for (var row = 1; row <= 60; row++)
            ListTile(
              title: Text('Row $row'),
              selected: _selectedRow == row,
              onTap: () => setState(() => _selectedRow = row),
            ),
        ],
      ),
    );
  }
}
