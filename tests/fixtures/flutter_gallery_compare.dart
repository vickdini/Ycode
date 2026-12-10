// A static Material screen for comparing Ycode's rendering with Apple's
// Simulator (tests/compare_simulator.py). It shows the common Material widgets
// at rest, with no running animations, so screenshots taken at different times
// match: an app bar, text styles and a wrapped paragraph, buttons, a text
// field, a switch, a checkbox, radios, a slider, a card with a shadow, list
// tiles, chips, icons, a decoded image drawn at several scales, gradients,
// clipped shapes and a bottom navigation bar. Tapping "Dialog" opens an alert
// dialog and tapping the text field brings up the keyboard. Since Apple's
// Simulator has no command-line taps, the environment variable GALLERY_SCENE
// (set with SIMCTL_CHILD_GALLERY_SCENE, which Ycode also passes on, and read
// by the native side in flutter_gallery_compare.swift) opens them at launch: `dialog` shows the dialog, `keyboard` focuses the text field,
// `bmp` decodes the images from BMP instead of PNG data, and `formats` from
// an animated GIF, an ICO and a lossless WebP.
import 'dart:convert' show base64Decode;
import 'dart:io' show zlib;
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

String scene = '';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  scene = await const MethodChannel('gallery_compare').invokeMethod<String>('scene') ?? '';
  final encode = scene == 'bmp' ? bmp : png;
  checker = encode(8, 8, (x, y) => (x + y).isEven ? 0x202020 : 0xF0C020);
  photo = encode(64, 64, (x, y) {
    final r = (x * 4) & 0xFF, g = (y * 4) & 0xFF, b = ((x ^ y) * 4) & 0xFF;
    return (r << 16) | (g << 8) | b;
  });
  checker2 = checker;
  if (scene == 'formats') {
    // The same pixels: the checker as a two-frame GIF whose first frame
    // shows for a minute and as an ICO holding a PNG, the photo as a
    // lossless WebP.
    checker = base64Decode(_checkerGif);
    checker2 = base64Decode(_checkerIco);
    photo = base64Decode(_photoWebp);
  }
  runApp(const GalleryCompareApp());
}

class GalleryCompareApp extends StatelessWidget {
  const GalleryCompareApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      debugShowCheckedModeBanner: false,
      title: 'Gallery compare',
      theme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.light),
      darkTheme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.dark),
      home: const GalleryPage(),
    );
  }
}

/// RGB pixels of `width` × `height` from a colour function.
typedef Pixels = int Function(int x, int y);

/// An uncompressed 24-bit BMP, which Flutter's codecs decode too.
Uint8List bmp(int width, int height, Pixels rgb) {
  final row = (width * 3 + 3) & ~3;
  final size = 54 + row * height;
  final data = ByteData(size);
  data.setUint8(0, 0x42);
  data.setUint8(1, 0x4D);
  data.setUint32(2, size, Endian.little);
  data.setUint32(10, 54, Endian.little);
  data.setUint32(14, 40, Endian.little);
  data.setInt32(18, width, Endian.little);
  data.setInt32(22, -height, Endian.little); // top-down rows
  data.setUint16(26, 1, Endian.little);
  data.setUint16(28, 24, Endian.little);
  data.setUint32(34, row * height, Endian.little);
  for (var y = 0; y < height; y++) {
    for (var x = 0; x < width; x++) {
      final c = rgb(x, y);
      final at = 54 + y * row + x * 3;
      data.setUint8(at, c & 0xFF);
      data.setUint8(at + 1, (c >> 8) & 0xFF);
      data.setUint8(at + 2, (c >> 16) & 0xFF);
    }
  }
  return data.buffer.asUint8List();
}

int _crc(List<int> bytes) {
  var crc = 0xFFFFFFFF;
  for (final byte in bytes) {
    crc ^= byte;
    for (var k = 0; k < 8; k++) {
      crc = (crc & 1) != 0 ? (crc >> 1) ^ 0xEDB88320 : crc >> 1;
    }
  }
  return crc ^ 0xFFFFFFFF;
}

/// An 8-bit RGB PNG, so the fixture needs no asset files.
Uint8List png(int width, int height, Pixels rgb) {
  final raw = BytesBuilder();
  for (var y = 0; y < height; y++) {
    raw.addByte(0); // no filter
    for (var x = 0; x < width; x++) {
      final c = rgb(x, y);
      raw.add([(c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF]);
    }
  }
  final out = BytesBuilder()..add([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
  void chunk(String type, List<int> body) {
    final typed = [...type.codeUnits, ...body];
    out
      ..add((ByteData(4)..setUint32(0, body.length)).buffer.asUint8List())
      ..add(typed)
      ..add((ByteData(4)..setUint32(0, _crc(typed))).buffer.asUint8List());
  }

  final header = ByteData(13)
    ..setUint32(0, width)
    ..setUint32(4, height)
    ..setUint8(8, 8)
    ..setUint8(9, 2);
  chunk('IHDR', header.buffer.asUint8List());
  chunk('IDAT', zlib.encode(raw.toBytes()));
  chunk('IEND', const []);
  return out.toBytes();
}

// GALLERY_SCENE=bmp draws the same images from BMP data.
late Uint8List checker;
late Uint8List checker2;
late Uint8List photo;

const _checkerGif = 'R0lGODlhCAAIAIEAAPDAICAgIAAAAAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQAcBcAACwAAAAACAAIAAAIGQADABBIEMDAgwQLFkSIUOFBhgkhGnQYICAAIfkEAXAXAgAsAAAAAAgACACB8MAgICAgAAAAAAAACBkAAQQQSDDAwIMECxZEiFDhQYYJIRp0CCAgADs=';
const _checkerIco = 'AAABAAEACAgAAAAAIABUAAAAFgAAAIlQTkcNChoKAAAADUlIRFIAAAAIAAAACAgCAAAAS20p3AAAABtJREFUeJxjUFBQ+HBAAZNkwCqqoKDAMCh1AAB0XUYBf5hv7AAAAABJRU5ErkJggg==';
const _photoWebp = 'UklGRhoBAABXRUJQVlA4TA0BAAAvP8APAM1lRP9jIRZM5s/dl0DhB7z/EyD9gRq3bSMO+f+rezmZCwwBC8i2hUQHP4ZhGIZhGIZhGIZhGIZhGIZhGIZhGIZngpHbtpHQztbNOgTCvIFIpltRDcP3oviL8eh4UVVNRseLIuIrIqYzAduwnxrUbCZgHV7u5mMBRV2bxVhAccv13AIs+ziudee1BVj1cVzrznsLsO7juNadzxZg08dxrrvjuG0fx7nujuN2fRynurvc7ds5inprDu0cRbk1x5wj9o5TzhF7xznniL3jknPE3nHNOWLvuOUcsXfcc47YOx45x7t3+gLevdMX8O6dvoB37/QFvHmnd/zNO73jL94Zvhd1uhV///8OBQA=';

class GalleryPage extends StatefulWidget {
  const GalleryPage({super.key});

  @override
  State<GalleryPage> createState() => _GalleryPageState();
}

class _GalleryPageState extends State<GalleryPage> {
  bool switched = true;
  bool checked = true;
  int radio = 1;
  double slider = 0.4;
  int tab = 0;

  @override
  void initState() {
    super.initState();
    if (scene == 'dialog') {
      WidgetsBinding.instance.addPostFrameCallback((_) => _dialog(context));
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final text = theme.textTheme;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Gallery compare'),
        leading: const Icon(Icons.menu),
        actions: const [
          Padding(padding: EdgeInsets.all(8), child: Icon(Icons.search)),
          Padding(padding: EdgeInsets.all(8), child: Icon(Icons.more_vert)),
        ],
        backgroundColor: theme.colorScheme.primaryContainer,
      ),
      body: ListView(
        padding: const EdgeInsets.all(12),
        children: [
          Text('Headline Small', style: text.headlineSmall),
          Text('Title Medium · Body text below wraps across lines', style: text.titleMedium),
          const SizedBox(height: 4),
          Text(
            'The quick brown fox jumps over the lazy dog. Sphinx of black quartz, '
            'judge my vow! 0123456789 — “quotes”, ellipsis… and kerning: AV To Wa.',
            style: text.bodyMedium,
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 4,
            children: [
              FilledButton(onPressed: () {}, child: const Text('Filled')),
              OutlinedButton(onPressed: () {}, child: const Text('Outlined')),
              TextButton(onPressed: () => _dialog(context), child: const Text('Dialog')),
              ElevatedButton.icon(
                onPressed: () {},
                icon: const Icon(Icons.favorite),
                label: const Text('Elevated'),
              ),
            ],
          ),
          const SizedBox(height: 8),
          TextField(
            autofocus: scene == 'keyboard',
            decoration: const InputDecoration(
              labelText: 'Email',
              hintText: 'you@example.com',
              prefixIcon: Icon(Icons.mail_outline),
              border: OutlineInputBorder(),
            ),
          ),
          Row(
            children: [
              Switch(value: switched, onChanged: (v) => setState(() => switched = v)),
              Checkbox(value: checked, onChanged: (v) => setState(() => checked = v!)),
              Radio<int>(value: 1, groupValue: radio, onChanged: (v) => setState(() => radio = v!)),
              Radio<int>(value: 2, groupValue: radio, onChanged: (v) => setState(() => radio = v!)),
              Expanded(
                child: Slider(value: slider, onChanged: (v) => setState(() => slider = v)),
              ),
            ],
          ),
          Card(
            elevation: 6,
            child: Column(
              children: [
                const ListTile(
                  leading: CircleAvatar(child: Text('YC')),
                  title: Text('Card with shadow'),
                  subtitle: Text('Elevation 6, rounded corners'),
                  trailing: Icon(Icons.chevron_right),
                ),
                const Divider(height: 1),
                ListTile(
                  leading: const Icon(Icons.wifi),
                  title: const Text('Wi-Fi'),
                  trailing: Text('Connected', style: text.bodySmall),
                ),
              ],
            ),
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 6,
            children: const [
              Chip(label: Text('Chip'), avatar: Icon(Icons.tag, size: 18)),
              InputChip(label: Text('Input'), onDeleted: _noop),
              FilterChip(label: Text('Filter'), selected: true, onSelected: _noopBool),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              // A nearest-neighbour upscale, a smooth upscale and a downscale.
              Image.memory(checker, width: 48, height: 48, fit: BoxFit.fill, filterQuality: FilterQuality.none),
              Image.memory(checker2, width: 48, height: 48, fit: BoxFit.fill, filterQuality: FilterQuality.medium),
              Image.memory(photo, width: 48, height: 48, fit: BoxFit.cover),
              ClipOval(child: Image.memory(photo, width: 48, height: 48)),
              Container(
                width: 64,
                height: 48,
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(12),
                  gradient: const LinearGradient(colors: [Colors.orange, Colors.purple]),
                ),
              ),
              Container(
                width: 48,
                height: 48,
                decoration: const BoxDecoration(
                  shape: BoxShape.circle,
                  gradient: RadialGradient(colors: [Colors.yellow, Colors.teal]),
                  boxShadow: [BoxShadow(blurRadius: 8, offset: Offset(2, 3), color: Colors.black54)],
                ),
              ),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceAround,
            children: const [
              Icon(Icons.home, size: 32),
              Icon(Icons.settings, size: 32),
              Icon(Icons.star_border, size: 32),
              Icon(Icons.access_alarm, size: 24),
              Icon(Icons.camera_alt_outlined, size: 24),
              Icon(Icons.check_circle, size: 20, color: Colors.green),
            ],
          ),
        ],
      ),
      floatingActionButton: FloatingActionButton(onPressed: () {}, child: const Icon(Icons.add)),
      bottomNavigationBar: NavigationBar(
        selectedIndex: tab,
        onDestinationSelected: (i) => setState(() => tab = i),
        destinations: const [
          NavigationDestination(icon: Icon(Icons.explore), label: 'Explore'),
          NavigationDestination(icon: Icon(Icons.commute), label: 'Commute'),
          NavigationDestination(icon: Icon(Icons.bookmark_border), label: 'Saved'),
        ],
      ),
    );
  }

  void _dialog(BuildContext context) {
    showDialog<void>(
      context: context,
      builder: (context) => AlertDialog(
        icon: const Icon(Icons.info_outline),
        title: const Text('Reset settings?'),
        content: const Text('This dialog checks the scrim, the rounded surface and its shadow.'),
        actions: [
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.pop(context), child: const Text('Reset')),
        ],
      ),
    );
  }
}

void _noop() {}
void _noopBool(bool _) {}
