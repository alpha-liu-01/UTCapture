// SPDX-License-Identifier: GPL-3.0-or-later
// M2 frame pacing test: a full-screen window that draws continuously and shows its own frame counter
// (frames swapped, modulo 256) as 8 blocks across the middle of the screen, most significant bit on
// the left, white = 1. Captured at 60 fps from a 120 Hz screen, every captured frame should show the
// counter 2 higher than the frame before; spikes/m2/pacing.py reads it.
import QtQuick 2.12
import QtQuick.Window 2.12

Window {
    id: win
    visible: true
    visibility: Window.FullScreen
    color: "#404040"
    property int frames: 0

    Connections {
        target: win
        function onFrameSwapped() { win.frames += 1 }
    }

    Row {
        anchors.verticalCenter: parent.verticalCenter
        Repeater {
            model: 8
            Rectangle {
                width: win.width / 8
                height: win.height / 4
                color: (win.frames >> (7 - index)) & 1 ? "white" : "black"
            }
        }
    }
}
