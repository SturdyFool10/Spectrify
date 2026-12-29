//! name Colour cycle
//! description The whole canvas slowly cycles through the hues; `spread` offsets the hue across it.
//! param speed float 0.05 -2 2 "Hue cycles per second"
//! param spread float 0.0 -2 2 "Hue offset across the canvas"
//! param angle float 0 0 360 "Direction of the spread in degrees"
//! param brightness float 1 0 1
float4 effect(Sample s)
{
    float h = time() * p_speed() + along(s, p_angle()) * p_spread();
    return float4(hsv(h, 1.0, p_brightness()), 1.0);
}
