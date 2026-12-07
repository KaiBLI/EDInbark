// Streaming upsampler by an integer ratio (e.g. DAB MP2 24 kHz -> 48 kHz).
//
// Polyphase FIR interpolator with a Kaiser-windowed sinc low-pass. Defaults
// (ratio 2, 48 taps per phase, cutoff 0.9, beta 8) at 24 -> 48 kHz:
//   - flat to < 0.001 dB up to 9 kHz, -0.3 dB at 10 kHz, -6 dB at 10.8 kHz
//   - images: -61 dB at 12 kHz, < -88 dB from 13 kHz
//   - latency: ~1 ms (47.5 output samples)
// Linear interpolation by comparison leaves images at roughly -5 dB.
//
// The last input samples are kept between calls, so audio can be fed frame by
// frame without discontinuities. One instance per channel.

// modified Bessel function of the first kind, order 0 (for the Kaiser window)
const besselI0 = (x: number): number => {
  let sum = 1
  let term = 1
  for (let k = 1; term > 1e-12 * sum; k++) {
    term *= (x / (2 * k)) ** 2
    sum += term
  }
  return sum
}

// filter split into `ratio` phases of `tapsPerPhase` taps each.
// each phase is normalised to unity DC gain.
const designPhases = (
  ratio: number,
  tapsPerPhase: number,
  cutoff: number,
  beta: number,
): Float32Array[] => {
  const len = tapsPerPhase * ratio
  // cutoff in cycles per output sample: fraction of the input Nyquist frequency
  const fc = (cutoff * 0.5) / ratio
  const i0Beta = besselI0(beta)

  const h = new Float64Array(len)
  for (let j = 0; j < len; j++) {
    const t = j - (len - 1) / 2
    const x = 2 * fc * t
    const sinc = x === 0 ? 1 : Math.sin(Math.PI * x) / (Math.PI * x)
    const r = (2 * j) / (len - 1) - 1
    const window = besselI0(beta * Math.sqrt(Math.max(0, 1 - r * r))) / i0Beta
    h[j] = 2 * fc * sinc * window
  }

  const phases: Float32Array[] = []
  for (let p = 0; p < ratio; p++) {
    const phase = new Float32Array(tapsPerPhase)
    let sum = 0
    for (let k = 0; k < tapsPerPhase; k++) {
      sum += h[k * ratio + p]
    }
    for (let k = 0; k < tapsPerPhase; k++) {
      phase[k] = h[k * ratio + p] / sum
    }
    phases.push(phase)
  }
  return phases
}

export class Upsampler {
  readonly ratio: number
  private readonly taps: number
  private readonly phases: Float32Array[]
  // the last (taps - 1) input samples of the previous call
  private history: Float32Array

  constructor(ratio: number, tapsPerPhase = 48, cutoff = 0.9, beta = 8) {
    if (!Number.isInteger(ratio) || ratio < 1) {
      throw new Error(`Upsampler: ratio must be a positive integer, got ${ratio}`)
    }
    this.ratio = ratio
    this.taps = tapsPerPhase
    this.phases = designPhases(ratio, tapsPerPhase, cutoff, beta)
    this.history = new Float32Array(tapsPerPhase - 1)
  }

  process(input: Float32Array): Float32Array {
    const { ratio, taps, phases } = this
    const hist = taps - 1

    // history followed by the new samples
    const buf = new Float32Array(hist + input.length)
    buf.set(this.history, 0)
    buf.set(input, hist)

    const output = new Float32Array(input.length * ratio)
    for (let i = 0; i < input.length; i++) {
      const idx = i + hist // position of input[i] in buf
      for (let p = 0; p < ratio; p++) {
        const phase = phases[p]
        let acc = 0
        for (let k = 0; k < taps; k++) {
          acc += phase[k] * buf[idx - k]
        }
        output[i * ratio + p] = acc
      }
    }

    this.history = buf.slice(buf.length - hist)
    return output
  }

  reset(): void {
    this.history.fill(0)
  }
}
