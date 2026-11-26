// Picks photos with the image_picker plugin from Ycode's simulated photo
// library and shows what it got.
//
// At launch the app makes these image_picker calls one after another; Ycode's
// simulated user answers each picker as YCODE_PICK says:
//   s  pickImage from the gallery: the picked file's pixel size and extension,
//      such as "s1200x800.jpg", "snull" when the user cancels, or "sE" and the
//      error code
//   m  pickMultiImage: the number of files, then each pixel size
//   r  pickImage with maxWidth 300 and imageQuality 80
//   c  pickImage from the camera, which the simulator lacks: "cnull" (the
//      plugin shows a "Camera not available." alert), or the error code when
//      camera access is denied
//   x  pickImage from the gallery again
//   d  "d1" once every call has returned
//
// Each row is drawn as grey cells in the safe area's top left corner, one
// 8-point cell per character, whose red, green, and blue channels all equal the
// character code, as in flutter_traits.dart. Below the rows, the image from s
// fills a 120 × 80 point box, and the first three images from m fill 60 × 60
// point boxes, so tests/flutter_photos.py can sample their pixels.

import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:image_picker/image_picker.dart';

const cell = 8.0;
const columns = 40;
const keys = ['s', 'm', 'r', 'c', 'x', 'd'];

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: PhotosProbe()));
}

class PhotosProbe extends StatefulWidget {
  const PhotosProbe({super.key});

  @override
  State<PhotosProbe> createState() => _PhotosProbeState();
}

Future<String> describe(XFile file) async {
  final bytes = await File(file.path).readAsBytes();
  final codec = await ui.instantiateImageCodec(bytes);
  final frame = await codec.getNextFrame();
  final image = frame.image;
  final extension = file.path.split('.').last;
  final size = '${image.width}x${image.height}';
  image.dispose();
  codec.dispose();
  return '$size.$extension';
}

String failure(Object error) {
  if (error is PlatformException) return 'E${error.code}';
  final name = error.runtimeType.toString();
  return 'E${name.length > 24 ? name.substring(0, 24) : name}';
}

class _PhotosProbeState extends State<PhotosProbe> {
  final rows = <String, String>{};
  final picker = ImagePicker();
  String? single;
  final multiple = <String>[];
  int heartbeat = 0;
  Timer? timer;

  @override
  void initState() {
    super.initState();
    // Keep drawing frames so the test can capture one after the last pick.
    timer = Timer.periodic(const Duration(milliseconds: 100), (_) {
      setState(() => heartbeat++);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => start());
  }

  void add(String row) => setState(() => rows[row[0]] = row);

  Future<void> start() async {
    try {
      final file = await picker.pickImage(source: ImageSource.gallery);
      if (file == null) {
        add('snull');
      } else {
        add('s${await describe(file)}');
        setState(() => single = file.path);
      }
    } catch (error) {
      add('s${failure(error)}');
    }
    try {
      final files = await picker.pickMultiImage();
      final sizes = <String>[];
      for (final file in files) {
        sizes.add((await describe(file)).split('.').first);
      }
      add('m${files.length}:${sizes.join(',')}');
      setState(() => multiple.addAll(files.map((file) => file.path)));
    } catch (error) {
      add('m${failure(error)}');
    }
    try {
      final file = await picker.pickImage(
        source: ImageSource.gallery,
        maxWidth: 300,
        imageQuality: 80,
      );
      add(file == null ? 'rnull' : 'r${await describe(file)}');
    } catch (error) {
      add('r${failure(error)}');
    }
    try {
      final file = await picker.pickImage(source: ImageSource.camera);
      add(file == null ? 'cnull' : 'c${await describe(file)}');
    } catch (error) {
      add('c${failure(error)}');
    }
    try {
      final file = await picker.pickImage(source: ImageSource.gallery);
      add(file == null ? 'xnull' : 'x${await describe(file)}');
    } catch (error) {
      add('x${failure(error)}');
    }
    add('d1');
  }

  @override
  void dispose() {
    timer?.cancel();
    super.dispose();
  }

  Widget picture(String? path, double width, double height) => SizedBox(
        width: width,
        height: height,
        child: path == null
            ? const ColoredBox(color: Color(0xFF000000))
            : Image.file(File(path), fit: BoxFit.fill, width: width, height: height),
      );

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final lines = [for (final key in keys) rows[key] ?? '$key-'];
    return ColoredBox(
      color: const Color(0xFF101820),
      child: Padding(
        padding: media.padding + const EdgeInsets.all(cell),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final row in lines)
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
            picture(single, 120, 80),
            const SizedBox(height: cell),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                for (var i = 0; i < 3; i++) ...[
                  picture(i < multiple.length ? multiple[i] : null, 60, 60),
                  const SizedBox(width: cell),
                ],
              ],
            ),
            const SizedBox(height: cell),
            Text(
              '${lines.join('\n')}\n$heartbeat',
              style: const TextStyle(
                color: Color(0xFFFFFFFF),
                fontSize: 12,
                decoration: TextDecoration.none,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
