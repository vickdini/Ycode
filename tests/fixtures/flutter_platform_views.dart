import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

/// Shows a native UIView (flutter_platform_views.swift) through a UiKitView,
/// 200 x 150 points, with a red Flutter square drawn over its lower right
/// corner, so the test can check where the native view lands and that Flutter
/// content composes above it. Taps that reach the native view come back over
/// "ycode/platform_views" and show as "native taps: N".
void main() => runApp(const PlatformViewProbe());

const channel = MethodChannel('ycode/platform_views');

class PlatformViewProbe extends StatefulWidget {
  const PlatformViewProbe({super.key});

  @override
  State<PlatformViewProbe> createState() => _PlatformViewProbeState();
}

class _PlatformViewProbeState extends State<PlatformViewProbe> {
  int taps = 0;

  @override
  void initState() {
    super.initState();
    channel.setMethodCallHandler((call) async {
      if (call.method == 'tapped') setState(() => taps = call.arguments as int);
    });
  }

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      debugShowCheckedModeBanner: false,
      home: Scaffold(
        backgroundColor: Colors.white,
        appBar: AppBar(title: const Text('Platform views')),
        body: Padding(
          padding: const EdgeInsets.only(left: 40, top: 40),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(
                width: 260,
                height: 190,
                child: Stack(
                  children: [
                    const SizedBox(
                      width: 200,
                      height: 150,
                      child: UiKitView(viewType: 'ycode/native-box'),
                    ),
                    Positioned(
                      left: 160,
                      top: 110,
                      child: Container(width: 80, height: 60, color: const Color(0xFFE00000)),
                    ),
                  ],
                ),
              ),
              Text('native taps: $taps', style: const TextStyle(fontSize: 24)),
            ],
          ),
        ),
      ),
    );
  }
}
