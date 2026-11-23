import 'package:flutter/material.dart';

void main() {
  runApp(const MaterialApp(home: RotationProbe()));
}

class RotationProbe extends StatefulWidget {
  const RotationProbe({super.key});

  @override
  State<RotationProbe> createState() => _RotationProbeState();
}

class _RotationProbeState extends State<RotationProbe> {
  bool tapped = false;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: OrientationBuilder(
        builder: (context, orientation) {
          final landscape = orientation == Orientation.landscape;
          return Stack(
            fit: StackFit.expand,
            children: [
              ColoredBox(
                color: landscape
                    ? (tapped ? const Color(0xFF214ACA) : const Color(0xFF279050))
                    : const Color(0xFFB43136),
              ),
              Center(child: Text(landscape ? 'Landscape' : 'Portrait')),
              if (landscape)
                Positioned(
                  right: 20,
                  top: 30,
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTap: () => setState(() => tapped = true),
                    child: const ColoredBox(
                      color: Color(0xFFF2C32C),
                      child: SizedBox(width: 80, height: 64),
                    ),
                  ),
                ),
            ],
          );
        },
      ),
    );
  }
}
