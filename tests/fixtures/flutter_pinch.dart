import 'package:flutter/material.dart';

void main() => runApp(const MaterialApp(home: PinchFixture()));

/// A red square at the screen's center that a two-finger pinch scales. One
/// finger only pans, so the square grows only if both touches arrive.
class PinchFixture extends StatefulWidget {
  const PinchFixture({super.key});

  @override
  State<PinchFixture> createState() => _PinchFixtureState();
}

class _PinchFixtureState extends State<PinchFixture> {
  double _scale = 1;
  double _start = 1;

  @override
  Widget build(BuildContext context) => GestureDetector(
    behavior: HitTestBehavior.opaque,
    onScaleStart: (details) => _start = _scale,
    onScaleUpdate: (details) => setState(() {
      _scale = (_start * details.scale).clamp(0.25, 4.0);
    }),
    child: ColoredBox(
      color: Colors.white,
      child: Center(
        child: Container(
          width: 100 * _scale,
          height: 100 * _scale,
          color: Colors.red,
        ),
      ),
    ),
  );
}
