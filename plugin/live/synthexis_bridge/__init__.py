# synthexis Ableton Live 12 MIDI Remote Script.
# Install to: ~/Music/Ableton/User Library/Remote Scripts/synthexis_bridge/

try:
    from ableton.v2.control_surface.capabilities import (
        NOTES_CC,
        PORTS_KEY,
        REMOTE,
        SCRIPT,
        inport,
        outport,
    )
except ImportError:
    from _Framework.Capabilities import (  # type: ignore
        NOTES_CC,
        PORTS_KEY,
        REMOTE,
        SCRIPT,
        inport,
        outport,
    )

from .bridge import SynthexisBridge


def get_capabilities():
    return {
        PORTS_KEY: [
            inport(port_name="synthexis", mac_name="synthexis", props=[NOTES_CC, SCRIPT, REMOTE]),
            outport(port_name="synthexis", mac_name="synthexis", props=[SCRIPT]),
        ]
    }


def create_instance(c_instance):
    return SynthexisBridge(c_instance)
