-- Minimal Logic Pro MIDI Device Script for synthexis.
-- Keeps the "synthexis control" virtual port identified as a dedicated
-- control surface device so Controller Assignments Learn binds cleanly.

function controller_info()
    return {
        model = "synthexis control",
        manufacturer = "synthexis",
        port_name = "synthexis control",
    }
end

function controller_initialize(applicationName, deviceNewlyDetected)
    return { midi = {} }
end

function controller_finalize()
    return { midi = {} }
end

function controller_midi_in(midiEvent, portName)
    return midiEvent
end

function controller_midi_out(midiEvent, name, valueString, color)
    return nil
end
