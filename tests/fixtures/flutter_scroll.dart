import 'package:flutter/material.dart';
import 'package:flutter/physics.dart';

void main() => runApp(
  MaterialApp(
    home: Scaffold(
      body: ListView.builder(
        padding: EdgeInsets.zero,
        physics: const DragOnlyPhysics(),
        itemCount: 40,
        itemExtent: 100,
        itemBuilder: (context, index) {
          const colors = [Colors.red, Colors.green, Colors.blue, Colors.orange];
          return ColoredBox(color: colors[index % colors.length]);
        },
      ),
    ),
  ),
);

class DragOnlyPhysics extends ClampingScrollPhysics {
  const DragOnlyPhysics({super.parent});

  @override
  DragOnlyPhysics applyTo(ScrollPhysics? ancestor) =>
      DragOnlyPhysics(parent: buildParent(ancestor));

  // A drag must move the list. The fixture excludes fling physics so the
  // final position does not depend on when the screenshot is captured.
  @override
  Simulation? createBallisticSimulation(ScrollMetrics position, double velocity) =>
      null;
}
