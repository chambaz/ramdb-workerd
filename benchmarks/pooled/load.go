// One disjoint lane per client. Walk a permutation of all keys per pass.
package main

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"slices"
	"strconv"
	"sync"
	"time"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func arg(n int) int { i, e := strconv.Atoi(os.Args[n]); check(e); return i }
func main() {
	addr, n, size, seconds := os.Args[1], arg(2), arg(3), arg(4)
	const lanes = 32
	if n < 512 || n&(n-1) != 0 {
		panic("power of two keys required")
	}
	client := http.Client{Timeout: 120 * time.Second, Transport: &http.Transport{MaxIdleConnsPerHost: 64}}
	call := func(op string, key int, write bool, want int) {
		method := "GET"
		if write {
			method = "POST"
		}
		url := "http://" + addr + "/" + op + "/" + strconv.Itoa(key) + "/" + strconv.Itoa(size)
		req, e := http.NewRequest(method, url, nil)
		check(e)
		res, e := client.Do(req)
		check(e)
		body, e := io.ReadAll(res.Body)
		check(e)
		check(res.Body.Close())
		if res.StatusCode != 200 || string(body) != strconv.Itoa(want) {
			panic(fmt.Sprintf("%s %d: got %.120s want %d", url, res.StatusCode, body, want))
		}
	}
	parallel := func(run func(int)) {
		var wg sync.WaitGroup
		for c := range lanes {
			wg.Add(1)
			go func() { defer wg.Done(); run(c) }()
		}
		wg.Wait()
	}
	if seconds == 0 {
		parallel(func(c int) {
			for i := c * 512; i < n; i += lanes * 512 {
				call("seed", i, true, 512)
			}
		})
		return
	}
	counts := make([]int, n)
	keys := make([]bool, n)
	for _, phase := range []string{"read", "matched", "mixed"} {
		var lat [lanes][2][]int64
		var token string
		_, e := fmt.Scanln(&token)
		check(e)
		start := time.Now()
		duration := time.Duration(seconds) * time.Second
		if phase == "read" {
			duration = min(15*time.Second, duration)
		}
		parallel(func(c int) {
			for t := 0; ; t++ {
				if phase == "matched" {
					if t >= 1000 {
						break
					}
				} else if time.Since(start) >= duration {
					break
				}
				x := uint32(t*lanes + c)
				if phase == "mixed" {
					x += 1000 * lanes
				}
				// Invertible on the low log2(n) bits.
				x = (x * 0x9e3779b1) & uint32(n-1)
				x ^= x >> 11
				x *= 0x85ebca6b
				i := int(x) & (n - 1)
				w := 0
				if phase != "read" && (t+c)%5 == 0 {
					w = 1
					counts[i]++
				}
				keys[i] = true
				a := time.Now()
				call("access", i, w == 1, counts[i])
				lat[c][w] = append(lat[c][w], time.Since(a).Microseconds())
			}
		})
		dt := time.Since(start).Seconds()
		row := map[string]any{"phase": phase, "seconds": dt}
		ops := 0
		for w, kind := range []string{"read", "write"} {
			var times []int64
			for c := range lanes {
				times = append(times, lat[c][w]...)
			}
			if len(times) == 0 {
				continue
			}
			ops += len(times)
			slices.Sort(times)
			p := func(p int) float64 { return float64(times[(len(times)-1)*p/1000]) / 1000 }
			row[kind] = map[string]any{"ops": len(times), "p50": p(500), "p99": p(990), "p999": p(999), "max": p(1000)}
		}
		seen := 0
		for _, v := range keys {
			if v {
				seen++
			}
		}
		row["distinct_so_far"] = seen
		row["ops"] = ops
		row["rps"] = float64(ops) / dt
		check(json.NewEncoder(os.Stdout).Encode(row))
	}
	var token string
	_, e := fmt.Scanln(&token)
	check(e)
	parallel(func(c int) {
		for i := c; i < n; i += lanes {
			if counts[i] != 0 {
				call("access", i, false, counts[i])
			}
		}
	})
	fmt.Println("verified")
}
