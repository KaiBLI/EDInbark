class PCMProcessor extends AudioWorkletProcessor {
    constructor() {
        super();
        this.audioQueue = [];
        this.bufferL = new Float32Array(0);
        this.bufferR = new Float32Array(0);
        this.started = false;

        this.maxQueueSize = 32;
        this.maxBufferSize = 48_000 * 2;

        // statistics, reported to the main thread about once per second
        this.underruns = 0;     // playback ran out of samples (counted once per gap)
        this.dropped = 0;       // buffers dropped because the queue was full
        this.inUnderrun = false;
        this.stopping = false;  // service stopped: running dry is expected
        this.statsInterval = Math.round(sampleRate / 128); // ~1 s of render quanta
        this.statsCounter = 0;

        // oxlint-disable-next-line unicorn/prefer-add-event-listener
        this.port.onmessage = (event) => {
            if (event.data && "reset" === event.data.type) {
                console.debug("PCMProcessor: reset");
                this.audioQueue = [];
                this.bufferL = new Float32Array(0);
                this.bufferR = new Float32Array(0);
                this.started = false;
                this.inUnderrun = false;
                this.stopping = false;
                this.underruns = 0;
                this.dropped = 0;
            }
            if (event.data && "stop" === event.data.type) {
                this.stopping = true;
            }
            if (event.data && "audio" === event.data.type) {
                let left = event.data.samples[0];
                let right = event.data.samples[1];

                if (this.audioQueue.length >= this.maxQueueSize) {
                    console.debug(`PCMProcessor: drop buffer: ${this.maxQueueSize - this.audioQueue.length}`);
                    this.audioQueue.shift();
                    this.dropped++;
                }

                this.stopping = false;
                this.audioQueue.push({ left, right });
            }
        };
    }

    reportStats() {
        if (++this.statsCounter < this.statsInterval) {
            return;
        }
        this.statsCounter = 0;

        let buffered = this.bufferL.length;
        for (const b of this.audioQueue) {
            buffered += b.left.length;
        }

        this.port.postMessage({
            type: "stats",
            underruns: this.underruns,
            dropped: this.dropped,
            bufferedMs: (buffered / sampleRate) * 1000,
        });
    }

    process(inputs, outputs) {
        const outputL = outputs[0][0];
        const outputR = outputs[0][1];

        this.reportStats();

        // Wait for a larger buffer before starting playback
        if (!this.started) {
            if (this.audioQueue.length < 4) {
                outputL.fill(0);
                outputR.fill(0);
                return true;
            } else {
                this.started = true;
            }
        }

        // Fill bufferL and bufferR until we have enough data to output
        while (this.bufferL.length < outputL.length && 0 < this.audioQueue.length) {
            const nextBuffer = this.audioQueue.shift();
            this.bufferL = new Float32Array([...this.bufferL, ...nextBuffer.left]);
            this.bufferR = new Float32Array([...this.bufferR, ...nextBuffer.right]);
        }

        // If still not enough, output silence
        if (this.bufferL.length < outputL.length) {
            if (!this.inUnderrun && !this.stopping) {
                this.underruns++;
            }
            this.inUnderrun = true;
            outputL.fill(0);
            outputR.fill(0);
            return true;
        }
        this.inUnderrun = false;

        // Output available samples
        outputL.set(this.bufferL.subarray(0, outputL.length));
        outputR.set(this.bufferR.subarray(0, outputR.length));

        // Remove played samples from the buffer
        this.bufferL = this.bufferL.slice(outputL.length);
        this.bufferR = this.bufferR.slice(outputR.length);

        return true;
    }

    static get parameterDescriptors() {
        return [];
    }
}

registerProcessor("pcm-processor", PCMProcessor);