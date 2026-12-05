// SPDX-License-Identifier: GPL-3.0-or-later
// M4 sound and picture sync test: once a second the screen turns white for 100 ms and a 50 ms beep
// plays at the same moment. spikes/m4/avsync.py finds both in a recording and measures the offset.
import QtQuick 2.12
import QtQuick.Window 2.12
import QtMultimedia 5.12

Window {
    id: win
    visible: true
    visibility: Window.FullScreen
    color: "black"

    SoundEffect {
        id: beep
        source: "file:///home/phablet/utcapture/spikes/beep.wav"
        volume: 0.3
    }

    Rectangle {
        id: flash
        anchors.fill: parent
        color: "white"
        visible: false
    }

    Timer {
        interval: 1000
        running: true
        repeat: true
        onTriggered: {
            flash.visible = true
            beep.play()
            off.restart()
        }
    }

    Timer {
        id: off
        interval: 100
        onTriggered: flash.visible = false
    }
}
