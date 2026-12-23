import subprocess, sys, tempfile

for engine in sys.argv[4:]:
    with tempfile.TemporaryDirectory() as path:
        subprocess.run(["taskset", "-c", "40-47", "./target/release/native",
                        path, *sys.argv[1:3], engine, sys.argv[3]], check=True, timeout=600)
