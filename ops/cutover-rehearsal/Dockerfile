FROM postgres:18-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
        curl lsof nginx openssl procps python3 redis-server \
    && rm -rf /var/lib/apt/lists/*
USER postgres
ENTRYPOINT ["python3", "-B", "/ops/test_cutover_live.py"]
