package main

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"slices"
	"strconv"
	"sync"
	"time"
)

func run(width, seconds int) {
	const clients = 32
	cli := http.Client{Transport: &http.Transport{MaxIdleConnsPerHost: 64}, Timeout: 20 * time.Second}
	defer cli.CloseIdleConnections()
	prefix := "http://" + os.Args[1] + "/" + strconv.Itoa(width) + "/"
	var wg sync.WaitGroup
	var latency [clients][]int64
	start := time.Now()
	for c := range clients {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for i := c; time.Since(start) < time.Duration(seconds)*time.Second; i += clients {
				const mask = (1 << 21) - 1
				base := uint32(i) * 0x6d2b79f5 & mask
				var best uint32
				for j := range width {
					v := (base + uint32(j)) * 0x9e3779b1 & mask
					id := (v ^ (v >> 11)) * 0x85ebca6b & mask
					price := (id * 0x9e3779b1 >> 8) + 1
					if id%7 != 0 && (best == 0 || price < best) {
						best = price
					}
				}
				t := time.Now()
				r, e := cli.Get(prefix + strconv.Itoa(int(base)))
				if e != nil {
					panic(e)
				}
				b, e := io.ReadAll(r.Body)
				r.Body.Close()
				if e != nil || r.StatusCode != 200 || string(b) != strconv.Itoa(int(best)) {
					panic("bad offer")
				}
				latency[c] = append(latency[c], time.Since(t).Microseconds())
			}
		}()
	}
	wg.Wait()
	elapsed := time.Since(start).Seconds()
	var all []int64
	for _, a := range latency {
		all = append(all, a...)
	}
	slices.Sort(all)
	if seconds > 2 {
		if err := json.NewEncoder(os.Stdout).Encode(map[string]any{"engine": os.Args[2], "width": width, "ops": len(all), "seconds": elapsed, "rps": float64(len(all)) / elapsed, "p50_us": all[len(all)/2], "p99_us": all[len(all)*99/100]}); err != nil {
			panic(err)
		}
	}
}
func main() {
	for _, w := range []int{1, 128, 1024} {
		run(w, 2)
		run(w, 10)
	}
}
