// Animated GIF, WebP, and APNG images in Flutter's Image widget, which plays
// them through the engine's MultiFrameCodec. tests/flutter_animated_images.py
// checks the frames Ycode draws over time, and tests/compare_simulator.py the
// last frame against Apple's Simulator. make_animated_images.py writes the
// images below and describes them.
//
// Each 40×40-pixel image is drawn 120 points square without filtering, so
// each image pixel covers 3×3 points:
//
//   gif   at (20, 120)    webp  at (160, 120)
//   apng  at (20, 260)    clock at (160, 260)
//
// The app prints `ANIM <name> frame <n> at <ms>` for each frame an image
// shows, with the milliseconds since the first frame of that image. With
// GALLERY_SCENE=noclock (see flutter_gallery_compare.swift) the looping clock
// is left out, so that the screen settles once the others have played.

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const channel = MethodChannel('gallery_compare');

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  String scene = '';
  try {
    scene = await channel.invokeMethod<String>('scene') ?? '';
  } on MissingPluginException {
    // Built without the gallery app delegate.
  }
  runApp(AnimatedImages(clock: scene != 'noclock'));
}

class AnimatedImages extends StatefulWidget {
  const AnimatedImages({super.key, required this.clock});

  final bool clock;

  @override
  State<AnimatedImages> createState() => _AnimatedImagesState();
}

class _AnimatedImagesState extends State<AnimatedImages> {
  late final Map<String, MemoryImage> images = {
    'gif': MemoryImage(base64Decode(gifOnce)),
    'webp': MemoryImage(base64Decode(webpOnce)),
    'apng': MemoryImage(base64Decode(apngOnce)),
    if (widget.clock) 'clock': MemoryImage(base64Decode(clockGif)),
  };
  final streams = <ImageStream, ImageStreamListener>{};

  @override
  void initState() {
    super.initState();
    for (final MapEntry(key: name, value: image) in images.entries) {
      final watch = Stopwatch();
      var frames = 0;
      final stream = image.resolve(ImageConfiguration.empty);
      final listener = ImageStreamListener((info, synchronous) {
        if (!watch.isRunning) watch.start();
        debugPrint('ANIM $name frame ${frames++} at ${watch.elapsedMilliseconds}');
      }, onError: (error, stack) => debugPrint('ANIM $name error $error'));
      stream.addListener(listener);
      streams[stream] = listener;
    }
  }

  @override
  void dispose() {
    streams.forEach((stream, listener) => stream.removeListener(listener));
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    const places = {
      'gif': Offset(20, 120),
      'webp': Offset(160, 120),
      'apng': Offset(20, 260),
      'clock': Offset(160, 260),
    };
    return ColoredBox(
      color: Colors.white,
      child: Stack(
        textDirection: TextDirection.ltr,
        children: [
          for (final MapEntry(key: name, value: image) in images.entries)
            Positioned(
              left: places[name]!.dx,
              top: places[name]!.dy,
              width: 120,
              height: 120,
              child: Image(image: image, filterQuality: FilterQuality.none, fit: BoxFit.fill),
            ),
        ],
      ),
    );
  }
}

// BEGIN IMAGES
const gifOnce = 'R0lGODlhKAAoAPIAAAAAAP8AAADIAAAA///cAAAAAAAAAAAAACH5BAUeAAAALAAAAAAoACgAAAMpGLrc/jDKSau9OOvNu/9gKI5kaZ5oqq5s675wLM90bd94ru987/9ARgIAIfkECR4AAAAsAAAAABQAFAAAAxM4utz+MMpJq7046827/2Aojl4CACH5BAUeAAAALBQAFAAUABQAAAMTKLrc/jDKSau9OOvNu/9gKI5eAgA7';
const webpOnce = 'UklGRsIAAABXRUJQVlA4WAoAAAASAAAAJwAAJwAAQU5JTQYAAAAAAAAAAQBBTk1GNgAAAAAAAAAAACcAACcAACwBAAJWUDhMHQAAAC8nwAkQDxDzH/MfDMJsoxnMn3YCd/+I/k9AJ4V5AEFOTUYoAAAAAAAAAAAAEwAAEwAALAEAAVZQOEwPAAAALxPABBAHENH/AgYiov8BAEFOTUYoAAAACgAACgAAEwAAEwAALAEAAlZQOEwPAAAALxPABAAHUOSI/gciov8BAA==';
const apngOnce = 'iVBORw0KGgoAAAANSUhEUgAAACgAAAAoCAYAAACM/rhtAAAACGFjVEwAAAAEAAAAAQvKVkYAAAAaZmNUTAAAAAAAAAAoAAAAKAAAAAAAAAAAASwD6AAAFtFh2AAAAEJJREFUeJztzrERACAAA6Hsv7RO4b0FBT072/nZ6oCgYB0QFKwDgoJ1QFCwDggK1gFBwTogKFgHBAXrgKBgHRB87QIM4nQ1mqAj3wAAABpmY1RMAAAAAQAAABQAAAAUAAAAAAAAAAABLAPoAgGUzoxUAAAAIWZkQVQAAAACeJxjYGD430BdPGrgqIGjBo4aOGrgCDUQAABYVo+GmLRsAAAAGmZjVEwAAAADAAAAFAAAABQAAAAUAAAAAAEsA+gAAVVBinYAAAAiZmRBVAAAAAR4nGP4//9/AzUxw6iBowaOGjhq4KiBI9VAAA3rc5zO/+wgAAAAGmZjVEwAAAAFAAAAFAAAABQAAAAUAAAAFAEsA+gAAFwdcEcAAAAhZmRBVAAAAAZ4nGNgOMHwn6p41MBRA0cNHDVw1MCRaiAARATHD1gROVUAAAAASUVORK5CYII=';
const clockGif = 'R0lGODlhKAAoAPIAAAAAAP8AAADIAAAA///cAAAAAAAAAAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQFCgAAACwAAAAAKAAoAAADKRi63P4wykmrvTjrzbv/YCiOZGmeaKqubOu+cCzPdG3feK7vfO//QEYCACH5BAUUAAAALAAAAAAoACgAAAMpKLrc/jDKSau9OOvNu/9gKI5kaZ5oqq5s675wLM90bd94ru987/9ARgIAIfkEBR4AAAAsAAAAACgAKAAAAyk4utz+MMpJq7046827/2AojmRpnmiqrmzrvnAsz3Rt33iu73zv/0BGAgAh+QQFKAAAACwAAAAAKAAoAAADKUi63P4wykmrvTjrzbv/YCiOZGmeaKqubOu+cCzPdG3feK7vfO//QEYCADs=';
// END IMAGES
